# SPDX-License-Identifier: MIT
"""Check the public Xavier eMMC record and optionally replay the private captures."""

import argparse
from datetime import datetime, timezone
import gzip
import hashlib
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / 'xavier'))
from root_peer import payload

HERE = Path(__file__).resolve().parent
PIN = 'a100a36f49b24424c9b039535ad395f4eef049ce7a4d69d78a8e2d9690f3eebc'
RUNS = {
    '68': ('legacy', 'first-refusal-legacy.bin', ('first-attempt',)),
    '70': ('address', 'first-refusal-address.bin', ('first-attempt',)),
    '71': ('four', 'first-prompt-four.bin', ('first-prompt', 'first-write', 'first-serial')),
    '72': ('eight', 'first-prompt-eight.bin',
           ('first-prompt', 'first-persistence', 'first-five', 'first-stress', 'first-serial')),
}
GUARD_BYTES = 4096
INNER_BYTES = 16384 * GUARD_BYTES
NANOSECONDS = 10 ** 9
SMP_PROBES = ('smp', 'smp-context', 'smp-lifetime', 'smp-job-control', 'smp-times')
SHA = r'[0-9a-f]{64}'
MARKER = 'keruba-xavier-ext4-persistence-v1'
SMP_AFFINITIES = [0, 1, 0x100, 0x101, 0x200, 0x201, 0x300, 0x301]


def require(condition, explanation):
    if not condition:
        raise ValueError(explanation)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fingerprint(path, decompress=False):
    sha, size = hashlib.sha256(), 0
    with (gzip.open(path, 'rb') if decompress else path.open('rb')) as file:
        for chunk in iter(lambda: file.read(1 << 20), b''):
            sha.update(chunk)
            size += len(chunk)
    return {'bytes': size, 'sha256': sha.hexdigest()}


def console(raw):
    return re.sub(rb'\x1b\[[0-?]*[ -/]*[@-~]', b'', raw).decode('ascii').replace('\r', '')


def fields(pattern, text, description):
    match = re.search(pattern, text, re.M)
    require(match is not None, f'missing {description}')
    return match.groups()


def utc(seconds):
    return datetime.fromtimestamp(seconds, timezone.utc).isoformat().replace('+00:00', 'Z')


def boot_prompt(raw, run):
    text = console(raw)
    require(text.startswith('\nKeruba / Jetson AGX Xavier / Tegra194\n'), 'wrong Xavier banner')
    if run in ('68', '70'):
        command, status = fields(r'^Keruba SDMMC4 Some\((\d+)\) Interrupt\((\d+)\)$', text, 'SDMMC4 refusal')
        require(text.endswith('Keruba boot refused eMMC root errno 5\n'), 'wrong refusal')
        return {'sdmmc_cmd': int(command), 'sdmmc_interrupt': int(status), 'root_errno': 5}

    require('Keruba eMMC USER clock=102000000 Hz\n' in text
            and 'Keruba vda eMMC guarded blocks=16384 read_only=false\n' in text,
            'missing writable 102 MHz eMMC USER window')
    require('/dev/root / ext4 rw,relatime 0 0\n' in text, 'missing writable ext4 mount')
    require('Alpine Linux 3.25.1 / aarch64 (ext4 root)\n' in text
            and text.endswith('keruba-alpine$ '), 'missing Alpine prompt')
    marker = 'written and synced' if run == '71' else 'persisted'
    require(f'xavier-ext4: marker {marker}\n' in text, 'wrong marker at first prompt')
    rows = re.findall(r'^Keruba CPU (\d+) affinity=0x([0-9a-f]+) timer=(\d+)$', text, re.M)
    cpus = len(rows)
    online, = fields(r'^Keruba SMP online=(\d+)$', text, 'online count')
    require(rows and int(online) == cpus and
            [[int(cpu), int(affinity, 16), int(timer)] for cpu, affinity, timer in rows]
            == [[cpu, affinity, 30] for cpu, affinity in enumerate(SMP_AFFINITIES[:cpus])],
            'CPU affinity or physical timer PPI differs')
    seconds, = fields(r'^Keruba MAX20024 RTC (\d+) UTC seconds$', text, 'RTC seed')
    return {'cpus': cpus, 'affinities': SMP_AFFINITIES[:cpus], 'timer_ppi': 30,
            'rtc_seconds': int(seconds), 'marker': marker}


def shutdown(text, cpus):
    outstanding, = fields(r'^Keruba SMP outstanding_at_stop=(\d+)$', text, 'outstanding returns')
    rows = re.findall(r'^Keruba SMP cpu=(\d+) runs=(\d+) timer=(\d+)(?: drained_tid=(\d+))?$', text, re.M)
    require([int(row[0]) for row in rows] == list(range(cpus)), 'incomplete per-CPU shutdown counters')
    parked, migrations, overlap = fields(r'^Keruba SMP parked=(\d+) migrations=(\d+) overlap_ns=(\d+)$',
                                        text, 'parked workers')
    storage = fields(r'^Keruba eMMC root reads=(\d+) writes=(\d+) flushes=(\d+) stop=Ok\(\(\)\)$',
                     text, 'successful eMMC shutdown')
    require(text.endswith('Keruba power down\n'), 'missing power down')
    return {
        'outstanding_returns': int(outstanding),
        'workers_parked': int(parked),
        'migrations': int(migrations),
        'parallel_overlap_ns': int(overlap),
        'work_runs': [int(row[1]) for row in rows],
        'timer_preemptions': [int(row[2]) for row in rows],
        'drained_tids': [int(row[3]) if row[3] else None for row in rows],
        'emmc_reads_writes_flushes': list(map(int, storage)),
    }


def guest_payload(text, run, data):
    body, sparse = data['payload'], data['sparse']
    marker = f'^{MARKER}$'
    fields(marker, text, 'guest persistence marker')
    if run == '71':
        release, first_date = fields(r'^Linux keruba (6\.12\.121-keruba) .*\n([^\n]+)\n0-3$', text, 'first guest UTC and CPU range')
        require(all(item in text for item in
                    ('fsync emmc.part && mv emmc.part emmc-test.bin', 'saved=0', 'sparse=0')),
                'missing saved payload or sparse hard-link transaction')
        result = fields(rf'^{body["bytes"]} emmc-test\.bin\n{body["sha256"]}  emmc-test\.bin\n'
                        rf'(\d+) {body["bytes"]} emmc-test\.bin$', text, 'saved payload digest and size')
    else:
        release, first_date = fields(r'^Linux keruba (6\.12\.121-keruba) .*\n0-7\n8\n([^\n]+)$', text,
               'first guest UTC, CPU range and nproc')
        result = fields(rf'^\d+ 644 1 {body["bytes"]} \d+ (\d+)\n'
                        rf'{body["sha256"]}  /var/lib/emmc-test\.bin$', text, 'persisted payload digest and size')
        fields(rf'^verified {body["bytes"]} bytes sha256={body["sha256"]}\nreturned=0$', text,
               'guest confirmation of peer verification')
    rows = re.findall(rf'^(\d+) 640 2 {sparse["bytes"]} {sparse["sectors"]}(?: \d+)?$', text, re.M)
    require(len(rows) == 2 and rows[0] == rows[1], 'guest hard links do not share the same inode')
    fields(rf'^{sparse["sha256"]}  (?:/var/lib/)?emmc-link$', text, 'guest sparse checksum')
    return {'first_utc': utc(int(datetime.strptime(first_date, '%a %b %d %H:%M:%S UTC %Y')
                            .replace(tzinfo=timezone.utc).timestamp())),
            'release': release, 'payload_mtime': int(result[0]), 'sparse_inode': int(rows[0])}


def stress(text):
    status = ''.join(f'{probe}-ok\n{probe}-status=0\n' for probe in SMP_PROBES)
    fields(r'^' + re.escape(status), text, 'five initial probe results')
    group = ''.join(f'{probe}-ok\n' for probe in SMP_PROBES)
    stress_results = re.findall(r'^' + re.escape(group) + r'pass=(\d+)$', text, re.M)
    require(list(map(int, stress_results)) == list(range(1, 11)) and '\nten=0\n' in text,
            'ten complete probe passes missing')
    counts = {probe: len(re.findall(rf'^{probe}-ok$', text, re.M)) for probe in SMP_PROBES}
    counts['smp-stop'] = len(re.findall(r'^smp-stop-ready$', text, re.M))
    require(counts == dict.fromkeys(SMP_PROBES, 11) | {'smp-stop': 1}, 'probe counts differ')
    snapshots = [
        [list(map(int, row.split()[1:])) for row in block.strip().splitlines()]
        for block in re.findall(r'^cpu +(?:\d+ +){9}\d+\n(?:cpu\d+ +(?:\d+ +){9}\d+\n)+', text, re.M)
    ]
    require(len(snapshots) == 2 and all(len(rows) == 9 for rows in snapshots),
            'initial and post-stress /proc/stat CPU snapshots missing')
    sample, timestamp = fields(r'^(\d+)\ntimestamp=(\d+)$', text, 'persisted UTC timestamp')
    require(sample == timestamp, 'guest file UTC and mtime differ')
    return {'probe_successes': counts, 'proc_stat': snapshots, 'timestamp_seconds': int(sample)}


def offsets(samples):
    require(len(samples) == 9 and all(a < b and a // NANOSECONDS in range(g - 2, g + 3)
                                      for a, b, g in samples), 'invalid wall-clock brackets')
    require(all(prev[1] <= following[0] and prev[2] <= following[2]
                for prev, following in zip(samples, samples[1:])), 'wall-clock samples out of order')
    lower = max(g * NANOSECONDS - b for a, b, g in samples)
    upper = min((g + 1) * NANOSECONDS - a for a, b, g in samples)
    require(lower < upper and max(abs(lower), abs(upper)) < NANOSECONDS, 'clock agreement exceeds one second')
    return [lower, upper]


def wall(directory, name, rx, origin):
    measure = json.loads((directory / name).read_bytes())
    a, b = measure['first'] - origin, measure['last'] - origin
    require(0 <= a < b <= len(rx), 'wall-clock slice outside serial capture')
    serial = rx[a:b]
    require(digest(serial) == measure['serial_sha256'], 'wall-clock serial digest differs')
    samples = measure['samples']
    values = re.findall(r'(?:^|\$ )date -u \+%s\n(\d+)\n', console(serial))
    require(list(map(int, values)) == [row[2] for row in samples], 'wall-clock serial samples differ')
    bounds = offsets(samples)
    require(bounds == [measure['offset_lower_ns'], measure['offset_upper_ns']], 'offset intersection differs')
    return {'samples': samples, 'bounds_ns': bounds, 'serial_sha256': digest(serial)}


def menu(directory, run, direction):
    text = (directory / f'menu{run}-{direction}.txt').read_text(encoding='ascii')
    origin, = fields(r'^waiting for one CBoot menu at offset (\d+)$', text, 'capture origin')
    option, location, selected = fields(r'^selected (\d+) after matching both entries (\d+) at (\d+) ns$',
                                        text, 'CBoot selection')
    confirmation, confirmed = fields(r'^confirmed (\d+) at (\d+) ns$', text, 'CBoot confirmation')
    require(option == confirmation == ('7' if direction == 'in' else '1')
            and int(location) > int(origin) and int(confirmed) > int(selected), 'wrong CBoot selection')
    return {'option': int(option), 'selected_ns': int(selected), 'confirmed_ns': int(confirmed)}, int(origin), int(location)


def captured_serial(directory, run, menu_offset):
    _, public, names = RUNS[run]
    captures = {}
    for name in names:
        part = (directory / f'{name}.bin').read_bytes()
        rx = (directory / f'{name}.rx').read_bytes()
        require(rx.endswith(part), f'{name} is not the Keruba suffix of its recording')
        if captures:
            previous, previous_rx = list(captures.values())[-1]
            require(part.startswith(previous) and rx.startswith(previous_rx), f'{name} does not extend prior capture')
        else:
            require((HERE / public).read_bytes() == part, f'{name} differs from public capture')
            firmware = rx[:len(rx) - len(part)]
            require(firmware[:menu_offset].endswith(b'Enter choice: ')
                    and b'[1]: "primary kernel"' in firmware and b'[7]: "Keruba eMMC root"' in firmware,
                    'CBoot menu absent from capture')
        captures[name] = part, rx
    return captures


def disk(text):
    inner, = fields(rf'^inner_sha256=({SHA})$', text, 'raw ext4 checksum')
    guards, = fields(rf'^guard_sha256=({SHA})$', text, 'combined guard-page checksum')
    whole, = fields(rf'^({SHA})  guarded-file$', text, 'whole file checksum')
    pages, = fields(r'^FIEMAP matched all (\d+) pages on emmc including both guards$', text, 'FIEMAP agreement')
    require(int(pages) * GUARD_BYTES == INNER_BYTES + 2 * GUARD_BYTES, 'wrong guarded file length')
    require(all(f'/boot/{file}: OK\n' in text for file in ('Image', 'initrd')),
            'Ubuntu kernel or initrd did not match')
    return {'inner_sha256': inner, 'guards_sha256': guards, 'whole_sha256': whole,
            'pages': int(pages)}


def ubuntu(text, data, ext4):
    result = disk(text)
    require(result['inner_sha256'] == ext4['sha256'] and ext4['bytes'] == INNER_BYTES,
            'archived ext4 image differs from Ubuntu direct read')
    require(re.findall(r'^Pass (\d+): Checking ', text, re.M) == list('12345'), 'missing e2fsck passes')
    files, blocks = fields(r'^checked\d+\.img: (\d+)/4096 files .* (\d+)/16384 blocks$', text, 'e2fsck summary')
    fields(rf'^{MARKER}$', text, 'Ubuntu debugfs marker')
    inodes = []
    for entry in re.split(r'^Inode: ', text, flags=re.M)[1:]:
        inode, kind, mode = fields(r'^(\d+)\s+Type: (\w+)\s+Mode:\s+(\d+)', entry, 'debugfs inode')
        size, = fields(r'\bSize: (\d+)', entry, 'debugfs file size')
        links, sectors = fields(r'^Links: (\d+)\s+Blockcount: (\d+)', entry, 'inode link and sector counts')
        require(kind == 'regular', 'expected a regular file')
        inodes.append([int(inode), mode, int(size), int(links), int(sectors)])
    body, sparse = data['payload'], data['sparse']
    require(len(inodes) >= 3 and inodes[0][1:4] == ['0644', body['bytes'], 1], 'unexpected payload inode')
    require(inodes[1] == inodes[2] and inodes[1][1:] ==
            ['0640', sparse['bytes'], 2, sparse['sectors']], 'sparse hard-link metadata differs')
    require(re.findall(rf'^({SHA})  -$', text, re.M)[:3] ==
            [body['sha256'], sparse['sha256'], sparse['sha256']], 'Ubuntu debugfs digests differ')
    result.update({'e2fsck_files': int(files), 'e2fsck_blocks': int(blocks),
                   'payload_inode': inodes[0], 'sparse_inode': inodes[1]})
    menu_sha = re.search(rf'^({SHA})  /boot/extlinux/extlinux\.conf$', text, re.M)
    if menu_sha:
        result['menu_sha256'] = menu_sha[1]
    return result


def rehearsal(directory, cpus, data, image):
    rehearsal_dir = directory / 'rehearsal'
    report = json.loads((rehearsal_dir / 'record.json').read_bytes())
    require(report['machine'] == 'QEMU virt' and report['cpus'] == cpus, 'wrong emulator or CPU count')
    require(report['fixture'] == data['fixture']['sha256'] and report['image'] == image['sha256'],
            'QEMU seed or loaded image differs')
    require(len(report['boots']) == 2, 'wrong QEMU boot count')
    for boot, (entry, marker) in enumerate(zip(report['boots'], ('written and synced', 'persisted')), start=1):
        raw = (rehearsal_dir / f'boot-{boot}.bin').read_bytes()
        text = console(raw)
        require(entry['boot'] == boot and entry['serial'] == digest(raw)
                and f'Keruba SMP online={cpus}\n' in text and f'xavier-ext4: marker {marker}\n' in text
                and '/dev/root / ext4 rw,relatime 0 0\n' in text
                and 'Keruba power down\n' in text, f'QEMU boot {boot} differs')
    return {'cpus': cpus, 'boots': report['boots']}


def peer(directory, run, data):
    text = (directory / f'rootwire{run}.txt').read_text(encoding='ascii')
    size, sha = data['payload']['bytes'], data['payload']['sha256']
    fields(rf'^ready port=\d+ bytes={size} sha256={sha}$', text, 'peer expected payload')
    event = f'sent {size} bytes' if run == '71' else f'verified {size} bytes sha256={sha}'
    require(event in text.splitlines(), 'peer did not confirm transfer')


def replay(directory, run, data, image):
    entry, origin, offset = menu(directory, run, 'in')
    exit_menu, _, _ = menu(directory, run, 'out')
    captures = captured_serial(directory, run, offset - origin)
    first, _ = next(iter(captures.values()))
    prompt = boot_prompt(first, run)
    install = (directory / f'install{run}.log').read_text(encoding='ascii')
    primary = fields(r'^entry 7 uses /boot/([^ ]+), CPUs (\d+), (primary unchanged)$', install, 'primary entry check')
    name, cpus, _ = primary
    image_sha, = fields(rf'^({SHA})  /boot/{re.escape(name)}$', install, 'installed image checksum')
    require(int(cpus) == prompt.get('cpus', 4) and image_sha == image['sha256'], 'installed test image differs')
    primary_hashes = {
        name: fields(rf'^({SHA})  /boot/{name}$', install, 'Ubuntu primary boot-file checksum')[0]
        for name in ('Image', 'initrd')
    }
    result = {'menu_in': entry, 'menu_out': exit_menu, 'prompt': prompt,
              'primary': primary_hashes, 'before_disk': disk(install)}
    if run in ('68', '70'):
        result['disk'] = disk((directory / f'post{run}.txt').read_text(encoding='ascii'))
        if run == '68':
            require(fingerprint(directory / 'alpine.ext4.gz', decompress=True) == data['fixture'],
                    'archived blank fixture differs')
        return result

    raw, rx = captures['first-serial']
    text = console(raw)
    result['shutdown'] = shutdown(text, result['prompt']['cpus'])
    result['guest'] = guest_payload(text, run, data)
    result['ext4'] = fingerprint(directory / 'after.ext4.gz', decompress=True)
    result['disk'] = ubuntu((directory / 'postboot-ubuntu.txt').read_text(encoding='ascii'), data, result['ext4'])
    result['rehearsal'] = rehearsal(directory, result['prompt']['cpus'], data, image)
    result['wall'] = {
        stage: wall(directory, f'wall{run}{suffix}.json', rx, origin)
        for stage, suffix in (('before', ''), ('after', 'b'))
    }
    peer(directory, run, data)
    if run == '72':
        result['stress'] = stress(text)
        check = (directory / 'after-clock72.log').read_text(encoding='ascii')
        content, = fields(r'^(\d+)\ndebugfs ', check, 'Ubuntu read-back of the UTC timestamp file')
        mtime, = fields(r'^ mtime: 0x([0-9a-f]+):', check, 'Ubuntu UTC file mtime')
        require(int(content) == int(mtime, 16), 'Ubuntu timestamp contents and mtime differ')
        result['disk']['timestamp_seconds'] = int(content)
    return result


def make_test_payloads():
    body = payload()
    sparse = bytes(8388606) + b'XAVIER!'
    return {'payload': {'bytes': len(body), 'sha256': digest(body)},
            'sparse': {'bytes': len(sparse), 'sectors': 16, 'sha256': digest(sparse)}}


def check_record(record):
    data, runs = record['data'], record['runs']
    require(all(data[name] == proof for name, proof in make_test_payloads().items()),
            'generated test payloads differ')
    require(data['fixture']['bytes'] == INNER_BYTES, 'wrong fixture length')
    for run, (_, public, names) in RUNS.items():
        capture = HERE / public
        require(fingerprint(capture) == runs[run]['archive'][f'{names[0]}.bin']
                and boot_prompt(capture.read_bytes(), run) == runs[run]['facts']['prompt'],
                f'{run}: public capture differs')
    legacy, address, four, eight = (runs[run]['facts'] for run in RUNS)
    require([legacy['prompt']['sdmmc_cmd'], address['prompt']['sdmmc_cmd']] == [1, 13]
            and legacy['disk'] == address['disk']
            and legacy['disk']['inner_sha256'] == data['fixture']['sha256'],
            'refusal or unchanged fixture differs')
    require(all(run['primary'] == legacy['primary'] for run in (address, four, eight)),
            'Ubuntu primary kernel or initrd differs between installs')
    require(all(r['before_disk'] == legacy['disk'] for r in (legacy, address, four)),
            'first three installs did not start with the untouched fixture')
    require(len({r['disk']['guards_sha256'] for r in (legacy, address, four, eight)}) == 1
            and len({r['disk']['inner_sha256'] for r in (legacy, four, eight)}) == 3,
            'guard continuity or ext4 writes differ')
    require(runs['71']['commit'] == runs['72']['commit']
            and all(runs['71']['archive'][f'KerubaEMCBoot.{kind}'] ==
                    runs['72']['archive'][f'KerubaEMCBoot.{kind}'] for kind in ('Image', 'elf')),
            'physical four- and eight-core boots used different kernels')
    require([four['prompt']['cpus'], eight['prompt']['cpus']] == [4, 8], 'wrong physical CPU counts')
    require(all(phase['disk']['sparse_inode'][0] == phase['guest']['sparse_inode']
                for phase in (four, eight)), 'Ubuntu and the guest saw different sparse inodes')
    require(four['guest']['payload_mtime'] == eight['guest']['payload_mtime']
            and four['disk']['inner_sha256'] == eight['before_disk']['inner_sha256']
            and four['disk']['whole_sha256'] == eight['before_disk']['whole_sha256']
            and four['disk']['payload_inode'] == eight['disk']['payload_inode']
            and four['disk']['sparse_inode'] == eight['disk']['sparse_inode']
            and eight['stress']['timestamp_seconds'] == eight['disk']['timestamp_seconds'],
            'persisted payload, links or timestamp differs')
    for phase, cpus in ((four, 4), (eight, 8)):
        end = phase['shutdown']
        require(end['workers_parked'] == cpus - 1 and min(end['emmc_reads_writes_flushes']) > 0,
                'workers or eMMC did not finish cleanly')
        for measure in phase['wall'].values():
            require(offsets(measure['samples']) == measure['bounds_ns'], 'bad clock bound in public record')
    end = eight['shutdown']
    require(end['outstanding_returns'] == 7 and end['drained_tids'][0] is None
            and len(set(end['drained_tids'])) == 8
            and min(end['work_runs']) > 0 and min(end['timer_preemptions']) > 0,
            'eight-core worker returns or timer preemption differ')


def check(archives):
    raw = (HERE / 'record.json').read_bytes()
    require(digest(raw) == PIN, 'public record changed')
    record = json.loads(raw)
    check_record(record)
    for run, directory in archives.items():
        if directory is None:
            continue
        entry = record['runs'][run]
        for name, proof in entry['archive'].items():
            require(fingerprint(directory / name) == proof, f'{run}: archive input changed: {name}')
        if 'source-revisions.txt' in entry['archive']:
            expected = [entry['commit']]
            if 'tree' in entry:
                expected.append(entry['tree'])
            revisions = (directory / 'source-revisions.txt').read_text(encoding='ascii').splitlines()
            require(revisions[:len(expected)] == expected, f'{run}: archive source revision differs')
        require(replay(directory, run, record['data'], entry['archive'][entry['image']]) == entry['facts'],
                f'{run}: replay differs from public record')
        print(f'{run}: private capture matches')
    print('Verified the public Xavier eMMC, eight-core SMP and RTC record')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for option, _, _ in RUNS.values():
        parser.add_argument(f'--{option}-archive', type=Path)
    args = parser.parse_args()
    try:
        check({run: getattr(args, f'{option}_archive') for run, (option, _, _) in RUNS.items()})
    except (OSError, ValueError) as error:
        parser.exit(1, f'{error}\n')
