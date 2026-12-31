#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Review a complete linux_disk_check.py --all run and emit portable observations."""
import argparse
from collections import Counter
from dataclasses import dataclass
import json
from pathlib import Path
import re
import runpy
import shlex
import struct
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[1]
GATE = runpy.run_path(str(ROOT / 'scripts/linux_disk_check.py'))
DRIVER = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
REF = runpy.run_path(str(ROOT / 'compat/run-busybox-reference.py'))
disk_shutdown_error = runpy.run_path(str(ROOT / 'compat/disk_shutdown.py'))['disk_shutdown_error']
SHA = GATE['sha']
LINUX, KERUBA = 'linux', 'keruba'
KERNELS = {LINUX: 'linux.Image', KERUBA: 'kernel.Image'}
CHECKPOINTS = ('before-commit', 'after-commit', 'mid-checkpoint')


def require(condition, description):
    if not condition:
        raise ValueError(description)


@dataclass(frozen=True)
class Boot:
    label: str
    guest: str
    disk: str
    root: bool = True
    readonly: bool = False
    replay: bool = False


def expected_boots(suite, cpus):
    if suite in ('root', 'groups', 'cache'):
        guests = ((LINUX, KERUBA, LINUX, KERUBA) if suite == 'cache'
                  else (KERUBA, LINUX, KERUBA, KERUBA))
        for phase, guest in enumerate(guests):
            yield Boot(f'boot-{phase}', guest, 'root.img', readonly=phase == 3)
    elif suite == 'applets':
        for phase, guest in enumerate((KERUBA, LINUX, KERUBA, LINUX)):
            yield Boot(f'boot-{phase}', guest, 'applets.img', readonly=phase == 3)
    elif suite == 'capacity':
        yield Boot('phase-0', KERUBA, 'capacity.img', root=False)
        yield Boot('phase-1', LINUX, 'capacity.img', root=False, readonly=True)
    elif suite in ('interop', 'xattr', 'fileio', 'range', 'fallocate', 'publish'):
        for phase, guest in enumerate((LINUX, KERUBA, LINUX, KERUBA)):
            yield Boot(f'phase-{phase}', guest, 'disk.img' if suite == 'interop' else suite + '.img',
                       root=False, readonly=phase == 3 and suite != 'interop')
    elif suite == 'mount':
        for guest in KERNELS:
            for case in ('ro-rw-drive', 'ro-ro-drive', 'lifecycle'):
                label = f'{guest}-{cpus}-{case}'
                yield Boot(label + '-initial', guest, label + '.img', False, case == 'ro-ro-drive')
                if case == 'lifecycle':
                    yield Boot(label + '-reboot', guest, label + '.img', root=False)
    elif suite == 'remount':
        for guest in KERNELS:
            for case in ('nested', 'drive-ro', 'root'):
                label = f'{guest}-{cpus}-{case}'
                yield Boot(label, guest, label + '.img', case == 'root', case == 'drive-ro')
    elif suite == 'indexed':
        yield Boot('linux-create', LINUX, 'linux-indexed-source.img')
        yield Boot('guest-readonly', KERUBA, 'readonly-copy.img', readonly=True)
        yield Boot('guest-metadata', KERUBA, 'writable-copy.img')
        yield Boot('guest-write', KERUBA, 'writable-copy.img')
        yield Boot('linux-readback', LINUX, 'writable-copy.img')
    elif suite in ('orphan', 'held'):
        yield Boot('forced', KERUBA if suite == 'held' else LINUX, 'forced.img')
        yield Boot('recovered-linux', LINUX, 'recovered-linux.img', replay=True)
        yield Boot('recovered-keruba', KERUBA, 'recovered-keruba.img')
        yield Boot('readback', LINUX, 'recovered-keruba.img', readonly=True)
    elif suite == 'recovery':
        yield Boot('linux-specimen/forced', LINUX, 'linux-specimen/forced.img')
        yield Boot('linux-specimen/recovered', LINUX, 'linux-specimen/recovered.img', replay=True)
        yield Boot('cross-guest', KERUBA, 'cross-guest.img')
        yield Boot('cross-linux-readback', LINUX, 'cross-guest.img')
        for point in (*CHECKPOINTS, *('publish-' + p for p in CHECKPOINTS)):
            for guest in KERNELS:
                label = f'{guest}-{point}'
                yield Boot(label, guest, label + '.img', replay=guest == LINUX)
    else:
        raise ValueError(f'unknown guest suite {suite}')


def check_serial(data, boot, suite):
    error = disk_shutdown_error(data)
    require(error is None, f'{boot.label}: {error}')
    lines = data.replace(b'\r', b'').splitlines()
    if suite == 'held' and boot.label == 'forced':
        require(boot.guest == KERUBA and lines.count(b'HELD-CRASH-READY') == 1
                and data.replace(b'\r', b'').endswith(b'HELD-CRASH-READY\n')
                and len(re.findall(rb'^HELD-INODES:\d+:\d+$', b'\n'.join(lines), re.M)) == 1
                and not any(bad in data for bad in (b'Kernel panic', b'Oops:', b'BUG:', b'power down')),
                'missing held-file interruption point')
        return
    markers = [b'INTEROP-PASS'] if suite == 'interop' else [b'ROOT-TEST-PASS', b'ROOT-STATUS:0']
    if suite in ('xattr', 'capacity', 'fileio', 'range', 'fallocate', 'publish'):
        markers.append(suite.encode() + b'-ok')
    if suite == 'applets':
        markers.append(b'applets-ok-402')
    if suite == 'cache' and boot.label == 'boot-1':
        expected = (b'read-a read-renamed read-c read-d read-d read-c read-renamed read-a '
                    b'write-e write-f write-g write-h').split()
        seen = [line for line in lines if line.startswith((b'read-', b'write-'))]
        require(seen == expected, 'missing or misordered cache operations')
    require(all(lines.count(marker) == 1 for marker in markers), f'{boot.label}: pass markers')
    # Shell tracing prints the declaration of the EXIT trap on success.
    require(b'INTEROP-FAIL' not in lines and
            not any(bad in data for bad in (b'Kernel panic', b'Oops:', b'BUG:')),
            f'{boot.label}: guest failed')
    power = b'Keruba power down' if boot.guest == KERUBA else b'reboot: Power down'
    require(lines[-1].endswith(power), f'{boot.label}: poweroff')
    if boot.replay:
        require(b'recovery complete' in data, f'{boot.label}: Linux replay')


def review_native(text):
    rows = re.findall(r'^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; '
                      r'0 measured; 0 filtered out;', text, re.M)
    require(len(rows) == 2 and text.count('test result:') == 2, 'expected library and image tests')
    passed = sum(int(n) for n, _ in rows)
    ignored = sum(int(n) for _, n in rows)
    require(all(int(n) > 0 for n, _ in rows)
            and len(re.findall(r'^test [^\n]+ \.\.\. ok$', text, re.M)) == passed
            and len(re.findall(r'^test [^\n]+ \.\.\. ignored', text, re.M)) == ignored,
            'native test counts')
    return {'passed': passed, 'ignored': ignored}


def review_fixture_tests(native, logs):
    """Match tests skipped in the default Rust run to the image-backed runs."""
    ignored = re.findall(r'^test (\S+) \.\.\. ignored', native, re.M)
    expected = set(ignored)
    require(expected and len(expected) == len(ignored), 'duplicate or missing fixture tests')
    coverage = Counter()
    for log in logs:
        rows = re.findall(r'^test (\S+) \.\.\. ok$', log, re.M)
        counts = re.findall(r'^test result: ok\. (\d+) passed; 0 failed; 0 ignored; '
                            r'0 measured; \d+ filtered out;', log, re.M)
        require(rows and len(set(rows)) == len(rows) and counts == [str(len(rows))]
                and log.count('test result:') == 1, 'fixture test results')
        coverage.update(rows)
    require(set(coverage) == expected, 'fixture tests do not match the ignored tests')
    return dict(coverage)


def review_fixture_suite(text):
    tests = re.findall(r'^(\w+) \(test_fixture\.FixtureTests\.\1\) \.\.\. ok$', text, re.M)
    totals = re.findall(r'^Ran (\d+) tests in [\d.]+s$', text, re.M)
    require(tests and len(tests) == len(set(tests)) and totals == [str(len(tests))]
            and text.rstrip().endswith('\nOK'), 'fixture suite results')
    return len(tests)


def check_fsck(text, *, copy='/tmp/image'):
    lines = text.splitlines()
    require(len(lines) == 7 and lines[0].startswith('e2fsck ')
            and all(lines[n].startswith(f'Pass {n}: ') for n in range(1, 6))
            and lines[-1].startswith(copy + ': ') and lines[-1].endswith(' blocks'),
            'expected a clean five-pass e2fsck report')


@dataclass(frozen=True)
class X86Profile:
    accel: str
    native_tools: bool


def review_x86(data, boot, cpus):
    lines = data.replace(b'\r', b'').splitlines()
    if boot.guest == KERUBA:
        require(re.fullmatch(rb'Keruba x86_64 / PVH 0x[0-9a-f]+', lines[0]), 'x86-64 PVH header')
        init = b'/sbin/init' if boot.root else b'/init'
        require(sum(line.startswith(b'Keruba CPL3 ' + init + b' entry=') for line in lines) == 1,
                'x86-64 first task')
        startup = [s for s in lines if s.startswith(b'Keruba SMP online=')]
        require(startup == ([f'Keruba SMP online={cpus}'.encode()] if cpus > 1 else []),
                'x86-64 online CPU count')
        if cpus > 1 and boot.label != 'forced':
            require(sum(s.startswith(f'Keruba SMP parked={cpus - 1} '.encode()) for s in lines) == 1,
                    'x86-64 worker shutdown')
    else:
        prefix = rb'\[\s*[0-9]+\.[0-9]+\] '
        require(sum(bool(re.match(prefix + rb'Linux version 6\.12\.121 ', s)) for s in lines) == 1,
                'Linux x86-64 version')
        counts = [m[1] for s in lines
                  if (m := re.match(prefix + rb'smpboot: Total of (\d+) processors activated ', s))]
        require(counts == [str(cpus).encode()], 'Linux x86-64 CPU count')


def review_boot(directory, suite, boot, cpus, origins, x86=None):
    record = directory / boot.label
    command = record.with_suffix('.command.txt').read_text()
    args = command.splitlines() if suite == 'interop' else shlex.split(command)
    # Reconstruct the recorded absolute paths even if the archive has moved.
    kernel = Path(args[args.index('-kernel') + 1])
    base = kernel.parent
    require(base.is_absolute() and Path(args[0]).is_absolute(), f'{record}: tool and image paths')
    origins.add((str(base), args[0]))
    require(len(origins) == 1, f'{record}: inconsistent run or emulator')
    original = base / directory.name
    initrd = None if boot.root else original / (boot.label + '.cpio')
    expected = DRIVER['fixture_command'](args[0], base / KERNELS[boot.guest], initrd,
                                      original / boot.disk, cpus=cpus,
                                      readonly=boot.readonly, root=boot.root,
                                      **({'x86': True, 'accel': x86.accel} if x86 else {}))
    require(args == list(map(str, expected)), f'{record}: QEMU command')
    require((directory / boot.disk).is_file() and
            (boot.root or record.with_suffix('.cpio').is_file()), f'{record}: missing input')
    data = record.with_suffix('.serial.log').read_bytes()
    check_serial(data, boot, suite)
    if x86:
        review_x86(data, boot, cpus)
    require(record.with_suffix('.stderr.log').is_file(), f'{record}: missing stderr')
    if boot.label in ('linux-specimen/forced', 'forced'):
        suffix = '.e2fsck.txt' if suite in ('orphan', 'held') else '.check.txt'
        require('journal recovery required' in record.with_suffix(suffix).read_text(),
                'expected a dirty Linux specimen')
        dump = record.with_suffix('.logdump.txt').read_bytes()
        if suite == 'recovery':
            require(b'descriptor block' in dump and b'commit block' in dump, 'missing Linux commit')
        return 'recovery_required'
    suffix = '.txt' if suite in ('indexed', 'recovery', 'orphan', 'held') else '.log'
    check_fsck(record.with_suffix('.e2fsck' + suffix).read_text(),
               copy='./image' if x86 and x86.native_tools else '/tmp/image')
    return 'clean'


def load(path):
    return json.loads(path.read_text())


# The fixture profile must also match the artifacts, independently of
# which options the runner recorded in the command.
FORMATS = {
    'classic': (256, 0, 0x42, 0x63),
    'modern': (4096, 0x38, 0x2c2, 0x46b),
    'journal': (4096, 0x3c, 0x2c2, 0x46b),
}


def review_volume(image, name, dirty=False):
    profile, suite = name.split('-', 1)
    size_mib = 64 if suite == 'cache' else 8 if suite == 'capacity' and profile != 'journal' else 16
    group = 1024 if suite in ('groups', 'group-recovery') else 32768
    inodes, compat, incompat, ro = FORMATS[profile]
    if dirty:
        require(profile == 'journal', 'interruption without journal')
        incompat |= 4
    with image.open('rb') as f:
        f.seek(1024)
        sb = f.read(1024)
    require(image.stat().st_size == size_mib * 1024**2 and sb[56:58] == b'\x53\xef'
            and int.from_bytes(sb[88:90], 'little') == 256, f'{image}: ext4 image geometry')
    fields = tuple(int.from_bytes(sb[x:x + 4], 'little') for x in (0, 4, 24, 32, 92, 96, 100))
    require(fields == (inodes, size_mib * 256, 2, group, compat, incompat, ro),
            f'{image}: ext4 profile or recovery state')
    return {'size_mib': size_mib, 'inodes': inodes, 'blocks_per_group': group}


def orphan_counts(image):
    # Linux can leave the dirty superblock counters at their pre-transaction
    # values. These one-group fixtures have checkpointed bitmap changes.
    with image.open('rb') as f:
        f.seek(1024 + 4)
        blocks, = struct.unpack('<I', f.read(4))
        f.seek(1024 + 32)
        width, = struct.unpack('<I', f.read(4))
        require(0 < blocks <= width, 'expected a single orphan group')
        f.seek(4096 + 12)
        return struct.unpack('<HH', f.read(4))


def publication_inode(data, committed):
    rows = re.findall(rb'^PUBLICATION-(prior|next)-(\d+)$', data.replace(b'\r', b''), re.M)
    require(len(rows) == 1 and rows[0][0] == (b'next' if committed else b'prior'),
            'unexpected recovered file version')
    number = int(rows[0][1])
    require(number >= 11, 'invalid published inode')
    return number


def review_publication(directory, snapshots):
    """Check both original inode identities against the recovered bitmaps."""
    inspect = runpy.run_path(str(ROOT / 'compat/ext4/test_orphan.py'))['disk_state']
    folder = directory / 'publication-images'
    original = folder / 'before-commit.img'
    prior = publication_inode((directory / 'linux-publish-before-commit.serial.log').read_bytes(), False)
    start = inspect(original, [prior])
    require(len(start['chain']) == 1, 'missing anonymous file')
    temporary = start['chain'][0]
    require(temporary != prior, 'publication reused the live inode')
    for number, links, size in [(prior, 1, 6), (temporary, 0, 5)]:
        inode = start['inodes'][str(number)]
        require(inode['allocated'] and inode['links'] == links and inode['size'] == size,
                'unexpected initial publication inode')
    for point in CHECKPOINTS:
        committed = point != 'before-commit'
        live, gone = (temporary, prior) if committed else (prior, temporary)
        source = folder / f'{point}.img'
        review_volume(source, directory.name, dirty=True)
        snapshots['publish-' + point] = SHA(source)
        for guest in KERNELS:
            label = f'{guest}-publish-{point}'
            serial = (directory / f'{label}.serial.log').read_bytes()
            require(publication_inode(serial, committed) == live, f'{label}: publication identity')
            disk = directory / f'{label}.img'
            require(SHA(disk) == (directory / f'{label}.sha256').read_text().strip(),
                    f'{label}: recovered image mismatch')
            end = inspect(disk, [prior, temporary])
            survivor = end['inodes'][str(live)]
            require(not end['chain'] and not end['needs_recovery']
                    and not end['inodes'][str(gone)]['allocated'] and survivor['allocated']
                    and survivor['links'] == 1 and survivor['size'] == (5 if committed else 6)
                    and end['free_inodes'] == start['free_inodes'] + 1
                    and end['free_blocks'] == start['free_blocks'] + 1,
                    f'{label}: publication orphan or space mismatch')
    return {'prior_ino': prior, 'next_ino': temporary, 'reclaimed_inodes': 1, 'reclaimed_blocks': 1}


def review_effects(directory, suite, busybox_size, cpus=1, x86=None):
    facts = {}
    if suite in ('root', 'groups', 'cache', 'applets', 'xattr', 'fileio', 'range', 'fallocate', 'publish', 'capacity'):
        label = 'boot' if suite in ('root', 'groups', 'cache', 'applets') else 'phase'
        disk = 'root.img' if suite in ('root', 'groups', 'cache') else suite + '.img'
        phases = (0, 1) if suite == 'capacity' else (2, 3)
        after = [(directory / f'{label}-{n}.sha256').read_text().strip() for n in phases]
        require(after[0] == after[1] == SHA(directory / disk), 'read-only disk changed')
        facts['readonly_sha256'] = after[0]
    if suite == 'applets':
        applets = runpy.run_path(str(ROOT / 'compat/ext4/test_applets.py'))
        for phase in range(4):
            steps = applets['steps_for'](phase, phase in (1, 3))
            require((directory / f'boot-{phase}.guest.txt').read_bytes() == applets['test_root'].shell_input(steps),
                    f'boot-{phase}: applet script changed')
        facts['applet_count'] = 402
    if suite in ('mount', 'remount'):
        mount = suite == 'mount'
        base = SHA(directory / ('original.img' if mount else 'remount-base.img'))
        cases = ('ro-rw-drive', 'ro-ro-drive') if mount else ('drive-ro',)
        if mount:
            require((directory / 'initial.sha256').read_text().strip() == base, 'mount fixture')
        for guest in KERNELS:
            for case in cases:
                name = f'{guest}-{cpus}-{case}'
                require(SHA(directory / (name + '.img')) == base, f'{name}: read-only disk changed')
                if mount:
                    digest = (directory / (name + '-initial.sha256')).read_text().strip()
                    require(digest == base, f'{name}: read-only hash')
        facts['readonly_sha256'] = base
    if suite == 'cache':
        length = (5 if x86 else 4) * busybox_size
        require((directory / 'root.img').stat().st_size == 64 * 1024**2
                and 4 * length > 20 * 1024**2 and length + 2 <= 6 * 1024**2,
                'cache workload size')
        facts['initial_bytes_per_file'] = length
    if suite == 'capacity':
        observations = []
        for phase in range(2):
            lines = (directory / f'phase-{phase}.serial.log').read_bytes().splitlines()
            reports = [line for line in lines if line.startswith(b'capacity-bytes ')]
            require(len(reports) == 1, 'capacity report')
            observations.append(tuple(map(int, reports[0].split()[1:])))
        fill, wrote, retained, reused = observations[0]
        require(observations[0] == observations[1] and wrote == 4096 and retained > 0
                and fill - retained == reused == 8192, 'short write and reclaim counts')
        facts.update(filler_bytes=fill, short_write_bytes=wrote, retained_bytes=retained, reused_bytes=reused)
    if suite == 'groups':
        def counts(label):
            rows = load(directory / f'groups-{label}.json')
            require(len(rows) == 4, 'expected four groups')
            return [(r['free_blocks'], r['free_inodes'], r['directories']) for r in rows]
        check = runpy.run_path(str(ROOT / 'compat/ext4/group_checks.py'))['check']
        initial = counts('initial')
        for n in range(4):
            check(initial, counts(n), n, False, busybox_size, 1024)
        facts['file_bytes'] = busybox_size * 5
        facts['blocks_used_by_group'] = [a[0] - b[0] for a, b in zip(initial, counts(0), strict=True)]
    if suite == 'indexed':
        before, metadata, after = (load(directory / f'index-{stage}.json')
                                   for stage in ('before', 'metadata', 'after'))
        require(before['indexed'] and before['mode'] != '0o750'
                and metadata == dict(before, mode='0o750') and not after['indexed'],
                'directory index preservation or conversion')
        require(SHA(directory / 'linux-indexed-source.img') == SHA(directory / 'readonly-copy.img')
                == (directory / 'source.sha256').read_text().strip(), 'indexed source changed')
        facts.update(leaf_count=before['dx_entries'], linear_blocks=after['blocks'])
    if suite in ('orphan', 'held'):
        state = load(directory / 'forced.state.json')
        inspect = runpy.run_path(str(ROOT / 'compat/ext4/test_orphan.py'))['disk_state']
        require(state['needs_recovery'] and len(set(state['chain'])) == 2, 'missing orphan list')
        counters = []
        for label in ('forced', 'recovered-linux', 'recovered-keruba'):
            require(SHA(directory / (label + '.img')) == (directory / (label + '.sha256')).read_text().strip(),
                    f'changed {label} image')
            result = load(directory / (label + '.state.json'))
            require(result == inspect(directory / (label + '.img'), state['chain']),
                    f'{label} inode or allocation report')
            for inode in state['chain']:
                item = result['inodes'][str(inode)]
                require(item['allocated'] == (label == 'forced') and item['links'] == 0,
                        f'{label} orphan allocation')
            if label != 'forced':
                require(not result['needs_recovery'] and not result['last_orphan'], 'orphan cleanup')
                counters.append((result['free_blocks'], result['free_inodes']))
        require(counters[0] == counters[1], 'orphan recovery space counts')
        clean = inspect(directory / 'clean.img')
        require(SHA(directory / 'clean.img') == (directory / 'clean.sha256').read_text().strip()
                and counters[0] == (clean['free_blocks'] - 1, clean['free_inodes'] - 1),
                'expected only the marker to remain')
        used = orphan_counts(directory / 'forced.img')
        for label in ('recovered-linux', 'recovered-keruba'):
            require(orphan_counts(directory / (label + '.img')) == counters[0],
                    'group and superblock free counts disagree after recovery')
        released = tuple(end - before for end, before in zip(counters[0], used, strict=True))
        require(released == (2, 2), 'expected two orphan blocks and inodes reclaimed')
        facts.update(reclaimed_blocks=released[0], reclaimed_inodes=released[1])
        require((directory / 'readback.sha256').read_bytes() == (directory / 'recovered-keruba.sha256').read_bytes(),
                'orphan readback changed the disk')
        if suite == 'held':
            serial = (directory / 'forced.serial.log').read_bytes().replace(b'\r', b'')
            one, two = re.findall(rb'^HELD-INODES:(\d+):(\d+)$', serial, re.M)[0]
            records = [state['inodes'][n.decode()] for n in (one, two)]
            require([(v['size'], v['sectors']) for v in records] == [(24 << 20, 8), (32 << 20, 8)]
                    and counters[0] == (state['free_blocks'] + 2, state['free_inodes'] + 2),
                    'held sparse-file allocation')
        else:
            text = (directory / 'orphan-interruptions.cargo.log').read_text()
            require('test result: ok. 1 passed; 0 failed;' in text, 'orphan interruption test')
    if suite == 'recovery':
        specimen = directory / 'linux-specimen'
        for tag in ('clean', 'forced', 'recovered'):
            require(SHA(specimen / f'{tag}.img') == (specimen / f'{tag}.sha256').read_text().strip(),
                    f'changed {tag} image')
        review_volume(specimen / 'clean.img', directory.name)
        snapshots = {}
        for point in CHECKPOINTS:
            source = directory / 'checkpoint-images' / f'{point}.img'
            review_volume(source, directory.name, dirty=True)
            snapshots[point] = SHA(source)
            for guest in KERNELS:
                name = f'{guest}-{point}'
                require(SHA(directory / f'{name}.img') == (directory / f'{name}.sha256').read_text().strip(),
                        f'{name}: recovered image mismatch')
        facts['publication'] = review_publication(directory, snapshots)
        require(len(set(snapshots.values())) == 2 * len(CHECKPOINTS), 'checkpoint snapshots must differ')
        facts['interrupted_sha256'] = snapshots
    return facts


def review_suite(directory, cpus, busybox_size, origins=None, *, x86=None):
    if origins is None:
        origins = set()
    suite = directory.name.rsplit('-', 1)[1]
    boots = list(expected_boots(suite, cpus))
    expected = {directory / (boot.label + '.serial.log') for boot in boots}
    require(set(directory.rglob('*.serial.log')) == expected, f'{directory.name}: guest log set')
    counts = Counter()
    for boot in boots:
        counts[boot.guest] += 1
        counts[review_boot(directory, suite, boot, cpus, origins, x86)] += 1
    # A boot may reuse a previous boot's disk. Check each final artifact once.
    images = {boot.disk: boot.label.endswith('forced') for boot in boots}
    for disk, dirty in images.items():
        volume = review_volume(directory / disk, directory.name, dirty)
    facts = review_effects(directory, suite, busybox_size, cpus, x86)
    return counts, {'volume': volume, **facts}


def provenance(out, p):
    require(p['worktree_dirty'] is False and p['kernel_origin'] == 'built'
            and re.fullmatch(r'[a-f0-9]{40,64}', p['git_commit']), 'expected clean source build')
    for key, inputs in [('sources', GATE['source_inputs']), ('harness', GATE['harness_inputs'])]:
        require(p[key] == inputs() and p[key + '_sha256'] == GATE['mapping_hash'](p[key]),
                f'{key} differ from the run checkout')
    names = sorted(set(p['sources']) | set(p['harness']))
    commit = p['git_commit']
    tree = subprocess.check_output(['git', 'ls-tree', '-r', '--name-only', '-z', commit, '--', *names],
                                   cwd=ROOT, text=True)
    require(sorted(tree.rstrip('\0').split('\0')) == names, 'inputs missing from recorded revision')
    subprocess.run(['git', 'diff', '--no-ext-diff', '--quiet', commit, '--', *names], cwd=ROOT, check=True)
    tools = p['tools_sha256']
    required = {'cargo', 'rustc', 'git', 'qemu', 'docker', 'clang', 'python', 'rust_lld', 'llvm_objcopy'}
    require(required <= set(tools) <= required | {'rustup'}
            and all(re.fullmatch(r'[0-9a-f]{64}', value) for value in tools.values()), 'tool digests')
    toolchain = tomllib.loads((ROOT / 'rust-toolchain.toml').read_text())
    require(p['rust_release'] == toolchain['toolchain']['channel']
            and re.fullmatch(r'[A-Za-z0-9_.-]+', p['rust_host']), 'Rust toolchain')
    pinned = {'linux_image': REF['LINUX_IMAGE_SHA'], 'linux_config': REF['LINUX_CONFIG_SHA'],
              'busybox': REF['BUSYBOX_SHA']}
    require(pinned == p['references_sha256'], 'unexpected reference digests')
    for name, path in [('linux_image', 'linux.Image'), ('linux_config', 'linux.config'),
                       ('busybox', 'busybox')]:
        require(SHA(out / path) == pinned[name], f'{name} snapshot')
    require(SHA(out / 'kernel.Image') == p['kernel_sha256'], 'guest image changed')
    require(p['qemu_version'] == 'QEMU emulator version ' + REF['QEMU_VERSION']
            and p['container'] == runpy.run_path(str(ROOT / 'compat/ext4/fixture.py'))['CONTAINER'],
            'tool versions')
    return {k: p[k] for k in ('git_commit', 'kernel_sha256', 'references_sha256', 'kernel_origin',
                              'worktree_dirty', 'qemu_version', 'container', 'rust_release',
                              'rust_host', 'sources_sha256', 'harness_sha256', 'tools_sha256')}


def review(out):
    path = out / 'manifest.json'
    m = load(path)
    cpus = m['cpus']
    profiles = list(GATE['PROFILES'])
    require(m['schema'] == 'keruba-disk-check/1' and m['profiles'] == profiles
            and type(cpus) is int and 1 <= cpus <= 4, 'expected complete disk matrix')
    timeout = m['guest_timeout_seconds']
    require(timeout is None or (type(timeout) is int and timeout > 0), 'invalid timeout')
    inputs = provenance(out, m['provenance'])
    origins = set()
    checks = m['checks']
    require(m['result'] == 'pass' and (m['result'], m['summary']) == GATE['summary'](checks),
            'incomplete or failed run')
    plan = GATE['plan'](profiles, cpus, m['guest_timeout_seconds'], build=True)
    plan[0]['log'] = 'logs/preflight.log'
    totals, runs, skipped = Counter(), {}, {}
    for expected, check in zip(plan, checks, strict=True):
        name = expected['name']
        if expected['status'] == 'skipped':
            require(check == expected, f'{name}: unexpected skip')
            skipped[name] = check['reason']
            continue
        expected['status'] = 'pass'
        if 'command' in expected:
            expected['exit_code'] = 0
        expected['log_sha256'] = SHA(out / expected['log'])
        entry = {'log_sha256': expected['log_sha256']}
        if '--out' in expected.get('command', []):
            digest = GATE['artifact_hash'](out / name)
            expected['artifacts_sha256'] = entry['artifacts_sha256'] = digest
        require(check == expected, f'{name}: status, command or digest mismatch')
        if name == 'host':
            reports = ('volume-classic', 'vfs-modern', 'vfs-explicit-seed',
                       'modern-explicit-seed', 'vfs-three-groups')
            for report in reports:
                check_fsck((out / name / (report + '.e2fsck.log')).read_text())
            entry['clean'] = len(reports)
        if name == 'fixture-tests':
            entry['passed'] = review_fixture_suite((out / expected['log']).read_text())
        if name == 'native-tests':
            native = (out / expected['log']).read_text()
            entry.update(review_native(native))
            fixture_logs = [
                *sorted((out / 'host').glob('*.cargo.log')),
                out / 'journal-orphan/orphan-interruptions.cargo.log',
                out / 'journal-recovery/checkpoint.cargo.log',
                out / 'journal-group-recovery/checkpoint.cargo.log',
            ]
            entry['fixture_passes'] = review_fixture_tests(native, (p.read_text() for p in fixture_logs))
        if '--kernel' in expected.get('command', []):
            counts, entry['effects'] = review_suite(out / name, cpus, (out / 'busybox').stat().st_size, origins)
            entry.update(counts)
            totals.update(counts)
        runs[name] = entry
    require(len(origins) == 1, 'missing guest runs')
    _, qemu = origins.pop()
    require(SHA(qemu) == inputs['tools_sha256']['qemu'], 'QEMU binary changed')
    return {'schema': 'keruba-disk-review/1', 'provenance': inputs, 'cpus': cpus,
            'profiles': profiles, 'guest_timeout_seconds': m['guest_timeout_seconds'],
            'manifest_sha256': SHA(path), 'runs': runs, 'skipped': skipped, 'totals': totals}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(review(args.directory), indent=2, sort_keys=True))
    except (OSError, KeyError, ValueError, RuntimeError, IndexError, TypeError,
            struct.error, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Incomplete or inconsistent disk evidence: {exc}\n')
