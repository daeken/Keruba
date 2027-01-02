# SPDX-License-Identifier: MIT
"""Check the Xavier C5 HDMI record and optionally replay private captures."""

import argparse
from datetime import datetime, timezone
import gzip
import hashlib
import json
from pathlib import Path
import re
import struct

HERE = Path(__file__).resolve().parent
PIN = '9cc0ff19b5da1e9add57b7922919ed2a76f69800e2ec74fe8e692eaff4d5ec7d'
RUNS = {
    '73': ('window', 'first-window.bin', 'KerubaCaptureA'),
    '74': ('version', 'first-version.bin', 'KerubaCaptureB'),
    '75': ('lock', 'first-lock.bin', 'KerubaHD75'),
    '76': ('frame', 'first-frame-prompt.bin', 'KerubaHD76'),
}
HEADER = b'YUV4MPEG2 W1920 H1080 F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n'
CANARY = 0xCF269DA74530B118
WIDTH, HEIGHT = 1920, 1080
I420_BYTES = WIDTH * HEIGHT * 3 // 2
SHA = r'[0-9a-f]{64}'


def require(condition, what):
    if not condition:
        raise ValueError(what)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def fingerprint(path, decompress=False):
    size, digest = 0, hashlib.sha256()
    with (gzip.open(path, 'rb') if decompress else path.open('rb')) as file:
        for block in iter(lambda: file.read(1 << 20), b''):
            size += len(block)
            digest.update(block)
    return {'bytes': size, 'sha256': digest.hexdigest()}


def console(raw):
    return raw.replace(b'\x1b[6n', b'').decode('ascii').replace('\r', '')


def fields(pattern, text, what):
    match = re.search(pattern, text, re.M)
    require(match is not None, f'missing {what}')
    return match.groups()


def contains(text, lines, what):
    present = set(text.splitlines())
    require(all(line in present for line in lines), f'missing {what}')


def frame(path, expected):
    require(path.stat().st_size == len(HEADER) + I420_BYTES, 'wrong Y4M file length')
    raw = path.read_bytes()
    require(raw.startswith(HEADER) and len(raw) == len(HEADER) + I420_BYTES, 'wrong Y4M header or frame geometry')
    pixels = raw[len(HEADER):]
    intact = sum(word == CANARY for word, in struct.iter_unpack('<Q', pixels))
    facts = {'bytes': len(raw), 'sha256': sha256(raw), 'payload_sha256': sha256(pixels),
             'tail_384_sha256': sha256(raw[-384:]), 'payload_bytes': len(pixels),
             'header_bytes': len(HEADER), 'canary_words_tested': len(pixels) // 8}
    require(not intact, f'{intact} 64-bit canaries remain in the I420 frame')
    require(facts == expected, 'Y4M artifact differs from the archived first frame')


def prompt(raw, run):
    text = console(raw)
    require(text.startswith('\nKeruba / Jetson AGX Xavier / Tegra194\n')
            and text.endswith('keruba-alpine$ '), 'wrong physical prompt capture')
    contains(text, ('Keruba vda eMMC guarded blocks=16384 read_only=false',
                    'Keruba SMP online=8', '/dev/root / ext4 rw,relatime 0 0',
                    'Alpine Linux 3.25.1 / aarch64 (ext4 root)',
                    'xavier-ext4: marker persisted'), 'eight-CPU persistent Alpine root')
    contains(text, ('Keruba PCIe C5 01:00.0 id 0x38012ab', 'Keruba PCIe C5 01:00.0 class 0x4800000',
                    'Keruba PCIe C5 01:00.0 subsystem 0x61cfa',
                    'Keruba PCIe C5 MaxPayload bytes 0x100'), 'capture card identification')
    rtc, = fields(r'^Keruba MAX20024 RTC (\d+) UTC seconds$', text, 'boot RTC')
    firmware = re.findall(r'^Keruba HD60 firmware 0x1 0xb (0x[0-9a-f]+)$', text, re.M)
    expected = {
        '73': [], '74': ['0xbbbbbbbb'], '75': ['0xaaaaaaaa'], '76': ['0xbbbbbbbb', '0xaaaaaaaa'],
    }
    require(firmware == expected[run], 'wrong HD60 firmware replies')
    if run == '73':
        contains(text, ('Keruba C5 unavailable Window',), 'checked outbound iATU window refusal')
    else:
        contains(text, ('Keruba PCIe C5 Gen1 x1 Elgato HD60 Pro', 'Keruba PCIe C5 DMA off Ok(())'),
                 'operational PCIe link and DMA-off readback')
    if run == '74':
        contains(text, ('Keruba HDMI receiver Version(1, 11)',), 'incomplete readiness')
    timing = re.findall(r'^Keruba HD60 timing (0x[0-9a-f]+) (0x[0-9a-f]+) (0x[0-9a-f]+)$', text, re.M)
    if run in ('75', '76'):
        contains(text, ('Keruba HD60 locked 0x780 0x438 0x3c', 'Keruba HDMI 1920x1080p60 RGB'),
                 'progressive RGB signal lock')
        require(len(timing) >= 2 and all(row[0] == '0x8980465' and row[2] == '0x7800000' for row in timing),
                '1080p timing samples missing')
    if run == '76':
        base, ring, slot = (int(value, 16) for value in
                            fields(r'^Keruba HD60 ring (0x[0-9a-f]+) (0x[0-9a-f]+) (0x[0-9a-f]+)$',
                                   text, 'guarded DMA allocation'))
        require(slot == 0x466000 and ring == 4 * slot + 32 * 8192 and
                base % 4096 == 0 and base + ring <= 1 << 32, 'DMA ring geometry differs')
        ordered = ('Keruba PCIe C5 DMA on Ok(())', 'Keruba HD60 preview 0xf0801 0x0 0x2f7600',
                   'Keruba PCIe C5 DMA off Ok(())', 'Keruba HD60 stopped 0xf0801 0x0 0x0',
                   f'Keruba HDMI frame slot=0 I420 bytes={I420_BYTES} file={I420_BYTES + len(HEADER)}',
                   'Keruba HDMI saved /dev/hdmi-boot.y4m')
        contains(text, ordered, 'first DMA and teardown')
        positions = [text.index(line) for line in ordered]
        require(positions == sorted(positions), 'frame copy preceded DMA completion or teardown')
    else:
        require('Keruba PCIe C5 DMA on' not in text and 'Keruba HDMI frame slot=' not in text,
                'unexpected DMA before the first frame run')
    return {'rtc_seconds': int(rtc), 'firmware_replies': firmware, 'timing': [list(row) for row in timing]}


def menu(directory, run, direction):
    text = (directory / f'menu{run}-{direction}.txt').read_text(encoding='ascii')
    expected = '7' if direction == 'in' else '1'
    wanted = rf'^selected {expected} after matching both entries (\d+) at (\d+) ns$'
    offset, selected = map(int, fields(wanted, text, 'CBoot menu selection'))
    confirmed, = fields(rf'^confirmed {expected} at (\d+) ns$', text, 'CBoot selection confirmation')
    base, = fields(r'^waiting for one CBoot menu at offset (\d+)$', text, 'serial mirror start')
    require(offset > int(base) and int(confirmed) > selected, 'invalid CBoot confirmation')
    return selected, offset - int(base)


def captures(directory, run, menu_end, public):
    names = ['first-prompt', 'first-transfer', 'first-serial'] if run == '76' else ['first-prompt', 'first-serial']
    previous, previous_rx = b'', b''
    captures = {}
    for name in names:
        raw = (directory / f'{name}.bin').read_bytes()
        rx = (directory / f'{name}.rx').read_bytes()
        require(raw.startswith(previous) and rx.startswith(previous_rx) and rx.endswith(raw),
                f'{name} is not the continued Keruba serial slice')
        captures[name] = console(raw)
        previous, previous_rx = raw, rx
        if name == 'first-prompt':
            firmware = rx[:-len(raw)]
            require(raw == public and menu_end <= len(firmware) and firmware[:menu_end].endswith(b'Enter choice: ')
                    and b'[1]: "primary kernel"' in firmware and b'[7]: "Keruba eMMC root"' in firmware,
                    'public prompt or CBoot menu differs')
    return captures


def transfer(directory, capture, final, artifact):
    length, = fields(r'^-r--------\s+1\s+root\s+root\s+(\d+) Jan  1  1970 /dev/hdmi-boot\.y4m$',
                     capture, 'read-only RAM file at the filesystem epoch')
    digest, = fields(rf'^({SHA})  /dev/hdmi-boot\.y4m$', capture, 'guest frame checksum')
    require(int(length) == artifact['bytes'] and digest == artifact['sha256'], 'guest Y4M differs from archived frame')
    contains(capture, (*HEADER.decode('ascii').splitlines(), 'sent=0'), 'Y4M header and TCP send')
    contains(final[len(capture):], (f'{digest}  /dev/hdmi-boot.y4m', f'{artifact["tail_384_sha256"]}  -'),
             'repeat device checksums')
    receipt = (directory / 'studio-receipt.txt').read_text(encoding='ascii')
    fields(rf'^bytes={length}\n{digest}  \S+\.y4m$', receipt, 'Studio byte count and SHA-256')
    date, = fields(r'^Sat Jan  2 (\d\d:\d\d:\d\d) UTC 2027$', capture, 'first guest UTC')
    return {'guest_utc': f'2027-01-02T{date}Z', 'ram_file_mtime_date': '1970-01-01'}


def ubuntu(directory, run, record):
    text = (directory / 'postboot-ubuntu.txt').read_text(encoding='ascii')
    inner, = fields(rf'^inner_sha256=({SHA})$', text, 'Ubuntu inner-region digest')
    guards, = fields(rf'^guard_sha256=({SHA})$', text, 'Ubuntu guard digest')
    backing, = fields(rf'^({SHA})  guarded-file$', text, 'Ubuntu backing-file digest')
    contains(text, ('/boot/Image: OK', '/boot/initrd: OK', f'checked{run}.img: OK',
                    'FIEMAP matched all 16386 pages on emmc including both guards',
                    'keruba-xavier-ext4-persistence-v1',
                    f'{record["emmc_payload_sha256"]}  -'), 'Ubuntu boot files, eMMC guards and persisted payload')
    require(re.findall(r'^Pass (\d+): Checking ', text, re.M) == list('12345'), 'missing e2fsck passes')
    files, blocks = map(int, fields(rf'^checked{run}\.img: (\d+)/4096 files .* (\d+)/16384 blocks$',
                                   text, 'clean ext4 summary'))
    require(fingerprint(directory / 'after.ext4.gz', decompress=True) == {'bytes': 64 << 20, 'sha256': inner},
            'Ubuntu archived ext4 image differs')
    return {'inner_sha256': inner, 'guards_sha256': guards, 'whole_file_sha256': backing,
            'e2fsck_used_files': files, 'e2fsck_used_blocks': blocks}


def rehearsal(directory, entry, fixture):
    directory = directory / 'rehearsal'
    data = json.loads((directory / 'record.json').read_bytes())
    require(data['machine'] == 'QEMU virt' and data['cpus'] == 8 and data['fixture'] == fixture
            and data['image'] == entry['image_sha256'] and len(data['boots']) == 2,
            'QEMU rehearsal image, fixture or CPU count differs')
    for boot, (info, marker) in enumerate(zip(data['boots'], ('written and synced', 'persisted')), start=1):
        raw = (directory / f'boot-{boot}.bin').read_bytes()
        contains(console(raw), ('Keruba SMP online=8', '/dev/root / ext4 rw,relatime 0 0',
                                f'xavier-ext4: marker {marker}', 'Keruba power down'), 'QEMU writable Alpine boot')
        require(info['boot'] == boot and info['serial'] == sha256(raw), 'QEMU serial digest differs')
    return data['boots']


def replay(directory, run, record):
    _, public_name, _ = RUNS[run]
    entry = record['runs'][run]
    for name, expected in entry['archive'].items():
        require(fingerprint(directory / name) == expected, f'{run}: archive file differs: {name}')
    selected, menu_end = menu(directory, run, 'in')
    returned, _ = menu(directory, run, 'out')
    public = (HERE / public_name).read_bytes()
    capture = captures(directory, run, menu_end, public)
    final = capture['first-serial']
    counters = fields(r'^Keruba eMMC root reads=(\d+) writes=(\d+) flushes=(\d+) stop=Ok\(\(\)\)$',
                      final, 'eMMC shutdown')
    require(final.endswith('Keruba power down\n'), 'powerdown missing')
    require((directory / 'source-tree').read_text(encoding='ascii').strip() == entry['source_tree'],
            'recorded source tree hash differs')
    result = {
        'selected_ns': selected, 'returned_ns': returned,
        'emmc_reads_writes_flushes': list(map(int, counters)),
        'ubuntu': ubuntu(directory, run, record),
        'qemu': rehearsal(directory, entry, record['alpine_fixture_sha256']),
    }
    if run == '76':
        frame(directory / 'first-frame.y4m', record['frame'])
        result['transfer'] = transfer(directory, capture['first-transfer'], final, record['frame'])
    return result


def check(archives, supplied_frame):
    raw = (HERE / 'record.json').read_bytes()
    require(sha256(raw) == PIN, 'public record changed')
    record = json.loads(raw)
    require(record['frame']['bytes'] == I420_BYTES + len(HEADER)
            and record['frame']['canary_words_tested'] == I420_BYTES // 8,
            'invalid public frame geometry')
    require(record['card']['bar_bytes'] == [1 << 20, 1 << 12], 'wrong BAR dimensions')
    guards = set()
    previous_return = 0
    for run, (_, name, image) in RUNS.items():
        entry = record['runs'][run]
        public = HERE / name
        require(fingerprint(public) == entry['archive']['first-prompt.bin']
                and prompt(public.read_bytes(), run) == entry['prompt'], f'{run}: public prompt differs')
        require(entry['archive'][f'{image}.Image']['sha256'] == entry['image_sha256'], f'{run}: image digest differs')
        evidence = entry['evidence']
        guards.add(evidence['ubuntu']['guards_sha256'])
        utc_date = datetime.fromtimestamp(evidence['selected_ns'] // 10**9, timezone.utc).date()
        require(previous_return < evidence['selected_ns'] < evidence['returned_ns']
                and str(utc_date) == record['date_utc'], 'invalid boot order or UTC date')
        previous_return = evidence['returned_ns']
    require(len(guards) == 1, 'eMMC guards changed between boots')
    for run, directory in archives.items():
        if directory is not None:
            require(replay(directory, run, record) == record['runs'][run]['evidence'],
                    f'{run}: replay differs from the public record')
            print(f'{run}: private capture matches')
    if supplied_frame is not None:
        frame(supplied_frame, record['frame'])
        print('Supplied one-frame Y4M matches the captured file')
    print('Verified the public Xavier C5 HDMI input record')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for option, _, _ in RUNS.values():
        parser.add_argument(f'--{option}-archive', type=Path)
    parser.add_argument('--frame', type=Path, help='compare an original Y4M file with the first DMA result')
    args = parser.parse_args()
    try:
        check({run: getattr(args, f'{option}_archive') for run, (option, _, _) in RUNS.items()}, args.frame)
    except (OSError, ValueError) as error:
        parser.exit(1, f'{error}\n')
