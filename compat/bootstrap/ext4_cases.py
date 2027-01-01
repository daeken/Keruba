#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run the image-dependent Rust tests using binaries from a completed native run."""
import argparse
import filecmp
import json
import os
from pathlib import Path
import re
import runpy
import subprocess

from cycle import debugfs
from fixture import digest
from native import ROLES, checked_run
from review import HASH, GUEST_RELEASE, normalize, require, review
from run import boot, check_exit, clean_fs, copy_disk, dialogue, machine, outputs, transcript

INPUTS = ('classic.img', 'modern.img', 'seed.img', 'large.img', 'grouped.img',
          'clean.img', 'forced.img', 'recovered.img', 'orphan.img', 'freed.img')
CLEAN = ('volume.img', 'out-modern.img', 'out-seed.img', 'out-grouped.img', 'repeat.img')
CRASH = tuple(f'{kind}/{point}.img' for kind in ('journal', 'publication')
              for point in ('before-commit', 'after-commit', 'mid-checkpoint'))
VFS = 'vfs::disk::tests::mke2fs_fixture_survives_vfs_writeback'
BASE = '/work/Keruba/target/developer-tests/'


def commands(lib):
    # Three preparations exercise the same test against different inputs.
    # The final invocation runs every ignored test once with a fresh output.
    steps = [
        'uname -a',
        "cd /work/Keruba && git fsck --full --no-progress && git rev-parse HEAD 'HEAD^{tree}'",
        'cd target/developer-tests',
        'export T="$PWD/' + lib['path'].removeprefix(BASE) + '"',
        'sha256sum "$T"',
        'cd /work/fixtures && mkdir journal publication',
        'export RUST_MIN_STACK=100663296 RUST_TEST_THREADS=1',
        '"$T" --ignored --list',
        'export KERUBA_EXT4_TEST_SOURCE=classic.img KERUBA_EXT4_TEST_OUTPUT=volume.img',
        'export KERUBA_EXT4_JOURNAL_SOURCE=clean.img KERUBA_EXT4_JOURNAL_OUTPUT=journal '
        'KERUBA_EXT4_PUBLISH_OUTPUT=publication',
        'export KERUBA_EXT4_JOURNAL_FORCED=forced.img KERUBA_EXT4_JOURNAL_IMAGES=clean.img:recovered.img',
        'export KERUBA_EXT4_ORPHAN=orphan.img KERUBA_EXT4_ORPHAN_RECOVERED=freed.img',
        'export KERUBA_EXT4_CHECKSUM_REQUIRE_VARIANTS=1',
        'export KERUBA_EXT4_CHECKSUM_IMAGES=modern.img:seed.img:grouped.img:out-modern.img:'
        'out-seed.img:out-grouped.img',
        'export KERUBA_EXT4_RESIZE_IMAGES=modern.img:large.img:grouped.img:out-modern.img:out-grouped.img',
    ]
    for name in ('modern', 'seed', 'grouped'):
        steps += [f'export KERUBA_EXT4_VFS_TEST_SOURCE={name}.img KERUBA_EXT4_VFS_TEST_OUTPUT=out-{name}.img',
                  f'"$T" --ignored --exact {VFS}']
    return steps + [
        'export KERUBA_EXT4_VFS_TEST_SOURCE=modern.img KERUBA_EXT4_VFS_TEST_OUTPUT=repeat.img',
        '"$T" --ignored --test-threads=1',
        'sha256sum *.img journal/*.img publication/*.img',
        'cd /work/Keruba && git status --porcelain',
    ]


def inspect(text, role, source, lib, inputs):
    arch = source['arch']
    steps = commands(lib)
    check_exit(text, steps, role == 'linux', arch)
    blocks = outputs(text, steps)
    if role == 'linux':
        require(re.fullmatch(rf'Linux \S+ 6\.12\.121 .* {arch} GNU/Linux', blocks[0]), 'wrong Linux')
    else:
        require(blocks[0] == GUEST_RELEASE.format(arch), 'wrong Keruba')
    require(blocks[1].splitlines() == [source['commit'], source['tree']] and not blocks[-1],
            'wrong or changed checkout')
    require(blocks[4] == lib['sha256'] + '  ' + lib['path'], 'wrong test executable')
    names = re.findall(r'^([\w:]+): test$', blocks[7], re.M)
    require(len(set(names)) == len(names) == lib['ignored'] > 0, 'wrong ignored test list')
    if 'ignored_names' in lib:
        require(sorted(names) == lib['ignored_names'], 'fixture names differ from the native run')
    require(text.count('test result:') == 4, 'missing or extra invocation')
    for index, cmd in enumerate(steps):
        if not cmd.startswith('"$T" --ignored') or '--list' in cmd:
            continue
        expected = [VFS] if '--exact' in cmd else names
        require(re.findall(r'^test ([\w:]+) \.\.\. ok$', blocks[index], re.M) == expected,
                'incomplete test run')
        filtered = lib['passed'] + lib['ignored'] - len(expected)
        require(f'test result: ok. {len(expected)} passed; 0 failed; 0 ignored; 0 measured; '
                f'{filtered} filtered out;' in blocks[index], 'failed fixture test')
    hashes = re.findall(r'^([0-9a-f]{64})  (\S+)$', blocks[-2], re.M)
    files = {name: h for h, name in hashes}
    require(set(files) == set(INPUTS + CLEAN + CRASH) and len(hashes) == len(files),
            'missing or duplicate image')
    require({name: files[name] for name in INPUTS} == inputs, 'input images changed')
    require(files['repeat.img'] == files['out-modern.img'], 'different repeat output')
    for new, old in zip(CLEAN, ('classic.img', 'modern.img', 'seed.img', 'grouped.img', 'modern.img'),
                        strict=True):
        require(files[new] != files[old], 'writeback did not change ' + old)
    require(len(set(files[name] for name in CRASH)) == len(CRASH), 'duplicate checkpoint')
    return names, {name: files[name] for name in CLEAN + CRASH}


def prepare(fixture, old, folder, kernel, lib, expected):
    """Inject only the fixed data files into a byte-checked copy, without mounting it."""
    original = digest(old)
    require(expected is None or original == expected, 'unexpected native test disk')
    folder.mkdir()
    disk = folder / 'prep.img'
    copy_disk(old, disk)
    require(digest(disk) == original, 'copy changed')
    debugfs(disk, 'dump ' + lib['path'] + ' copied.elf', cwd=folder)
    require(digest(folder / 'copied.elf') == lib['sha256'], 'unexpected library test binary')
    require('fixtures' not in debugfs(disk, 'ls /work'), 'existing fixtures')
    inputs = {f: digest(fixture / f) for f in INPUTS}
    batch = ['mkdir /work/fixtures'] + [f'write {f} /work/fixtures/{f}' for f in INPUTS]
    subprocess.run(['debugfs', '-w', '-f', '-', disk.absolute()], cwd=fixture,
                   input='\n'.join(batch) + '\n', text=True, check=True)
    report = subprocess.check_output(['e2fsck', '-fn', disk], text=True, stderr=subprocess.STDOUT)
    require(clean_fs(report), 'bad test disk')
    (folder / 'prepare.e2fsck.txt').write_text(report)
    info = dict(base=original, prepared=digest(disk), kernel=digest(kernel), inputs=inputs, lib=lib)
    (folder / 'inputs.json').write_text(json.dumps(info, indent=2, sort_keys=True) + '\n')
    return disk


def check_clean(report, name):
    lines = report.splitlines()
    require(len(lines) == 7 and lines[0].startswith('e2fsck ') and
            all(lines[i].startswith(f'Pass {i}: ') for i in range(1, 6)) and
            lines[-1].startswith(name + ': '), 'failed ext4 check for ' + name)


def capture(folder, runs, source, lib, accel, disks):
    folder.mkdir()
    arch = source['arch']
    record = dict(schema=2 if disks is not None else 1, arch=arch, accel=accel,
                  commit=source['commit'], tree=source['tree'], runs={})
    for role in ROLES:
        base = runs[role]
        run = base / 'guest'
        info = json.loads((base / 'inputs.json').read_text())
        require(info['lib'] == lib and digest(base / 'prep.img') == info['prepared'],
                'unexpected input disk or test binary')
        inputs = info.pop('inputs')
        require(inputs == record.setdefault('inputs', inputs),
                'mismatched fixtures')
        actual = json.loads((run / 'launch.json').read_text())
        argv = actual['argv']
        require(digest(Path(argv[argv.index('-kernel') + 1])) == info['kernel'], 'wrong kernel')
        row = record['runs'][role] = dict(info, launch=normalize(actual, arch), checks={})
        if disks is not None:
            row['disk_after'] = digest(run / 'root.img')
        for key, path in [('serial', run / 'serial.log'), ('e2fsck', run / 'e2fsck.log'),
                          ('prepare', base / 'prepare.e2fsck.txt')]:
            saved = folder / f'{role}.{key}.txt'
            saved.write_text(transcript(path))
            row[key] = digest(saved)
        _, images = inspect((folder / f'{role}.serial.txt').read_text(), role, source, lib, inputs)
        # Six snapshots deliberately need journal replay. Check the other
        # five images immediately, keeping the snapshots intact for boot.
        for name in CLEAN + CRASH:
            dest = base / 'readback' / name
            dest.parent.mkdir(exist_ok=True, parents=True)
            require(not dest.exists() and not dest.is_symlink(), 'destination already exists')
            debugfs(run / 'root.img', f'dump /work/fixtures/{name} {dest.name}', cwd=dest.parent)
            require(digest(dest) == images[name], f'wrong persisted {name}')
            if name in CLEAN:
                row['checks'][name] = subprocess.check_output(
                    ['e2fsck', '-fn', dest.name], cwd=dest.parent, text=True, stderr=subprocess.STDOUT)
            else:
                with dest.open('rb') as file:
                    file.seek(1024 + 0x60)
                    require(int.from_bytes(file.read(4), 'little') & 4, 'missing recovery flag')
            if role == 'second':
                require(filecmp.cmp(dest, runs['linux'] / 'readback' / name, shallow=False),
                        f'{name} does not match Linux')
    (folder / 'record.json').write_text(json.dumps(record, sort_keys=True, indent=2) + '\n')
    return check(folder, source, lib, disks=disks)


def inputs_for(native):
    # The original quiet and named formats recorded only the starting disk.
    if native['schema'] < 3:
        return None
    return {role: native['runs'][role]['disk_after'] for role in ROLES}


def check(folder, source, lib, *, disks=None):
    record = json.loads((folder / 'record.json').read_text())
    arch = source['arch']
    require(type(record['schema']) is int and record['schema'] == (1 if disks is None else 2) and
            set(record['runs']) == set(ROLES) and
            all(record[k] == source[k] for k in ('arch', 'commit', 'tree')), 'wrong source')
    results = {}
    for role in ROLES:
        row = record['runs'][role]
        kernel = source['runs'][role]['input'] if role == 'linux' else source['kernel']
        require(row['kernel'] == kernel and row['lib'] == lib and
                HASH.fullmatch(row['base']) and HASH.fullmatch(row['prepared']) and
                row['base'] != row['prepared'], 'wrong media')
        if disks is not None:
            require(row['base'] == disks[role], 'wrong native test disk')
            require(HASH.fullmatch(row.get('disk_after', '')) and
                    row['disk_after'] not in (row['base'], row['prepared']), 'invalid output disk')
        expected = machine(f'qemu-system-{arch}', '/boot/kernel', Path('/root.img'), False,
                           arch, record['accel'])
        require(row['launch'] == dict(argv=expected, lines=dialogue(commands(lib))), 'wrong VM or commands')
        for kind in ('serial', 'prepare', 'e2fsck'):
            file = folder / f'{role}.{kind}.txt'
            require(digest(file) == row[kind], f'{role} {kind} changed')
            if kind != 'serial':
                require(clean_fs(file.read_text()), 'dirty outer filesystem')
        require(set(row['checks']) == set(CLEAN), 'missing output disk checks')
        for name in CLEAN:
            check_clean(row['checks'][name], name)
        results[role] = inspect((folder / f'{role}.serial.txt').read_text(), role,
                                source, lib, record['inputs'])
    require(results['linux'] == results['second'], 'test list or output images differ from Linux')
    return results['second']


def check_recovery(folder, source, images):
    """Link both boots of each crash snapshot to the guest tests that produced it."""
    record = json.loads((folder / 'record.json').read_text())
    require(source['arch'] == 'x86_64' and all(record[k] == source[k] for k in ('commit', 'tree')),
            'wrong recovery revision')
    launcher = runpy.run_path(str(Path(__file__).resolve().parents[2] / 'scripts/linux_disk.py'))
    command = launcher['fixture_command']('qemu-system-x86_64', '/boot/kernel', None, Path('/root.img'),
                                           x86=True, accel='kvm', root=True, bootstrap=True)
    require(record['argv'] == command, 'unexpected recovery machine')
    runs = record['runs']
    expected = {'cross-guest': None, 'cross-linux-readback': runs['cross-guest']['disk_after']}
    for image in CRASH:
        group, name = image.split('/')
        prefix = 'publish-' if group == 'publication' else ''
        for guest in ('linux', 'keruba'):
            expected[f'{guest}-{prefix}{Path(name).stem}'] = images[image]
    require(set(runs) == set(expected), 'incomplete recovery comparison')
    observed = {}
    for name, initial in expected.items():
        row = runs[name]
        linux = name.startswith('linux-') or name == 'cross-linux-readback'
        kernel = source['runs']['linux']['input'] if linux else source['kernel']
        require(row['kernel'] == kernel and HASH.fullmatch(row['disk_after']) and
                HASH.fullmatch(row['disk_before']) and (initial is None or row['disk_before'] == initial),
                'unexpected recovery inputs')
        path = folder / f'{name}.serial.txt'
        require(digest(path) == row['serial'], 'recovery transcript changed')
        text = path.read_text()
        lines = text.splitlines()
        require([s for s in lines if s.startswith('ROOT-')] == ['ROOT-TEST-PASS', 'ROOT-STATUS:0'],
                'recovery checks failed')
        if linux:
            require('Linux version 6.12.121 ' in lines[0] and lines[-1].endswith('reboot: Power down'),
                    'unexpected Linux boot')
            require(name == 'cross-linux-readback' or 'EXT4-fs (vda): recovery complete' in text,
                    'missing journal replay')
        else:
            require(lines[0].startswith('Keruba x86_64 / PVH ') and lines[-1] == 'Keruba power down',
                    'unexpected Keruba boot')
        if '-publish-' in name:
            state = 'prior' if name.endswith('before-commit') else 'next'
            found = re.findall(r'^PUBLICATION-' + state + r'-(\d+)$', text, re.M)
            require(len(found) == 1 and found == observed.setdefault(state, found), 'wrong published inode')
        check_clean('\n'.join(row['e2fsck']), './image')
    require(observed['prior'] != observed['next'], 'old inode was not replaced')
    return len(runs)


def main(args):
    def evidence(path):
        return path if args.review else path / 'evidence'
    source = review(evidence(args.cycle), args.commit, args.tree, args.sha256)
    arch = source.setdefault('arch', 'x86_64')
    native = checked_run(evidence(args.native), source)
    lib = native['runs']['second']['tests']['lib']
    disks = inputs_for(native)
    if args.review:
        names, images = check(args.output, source, lib, disks=disks)
    else:
        require(args.linux and args.inputs, 'supply --linux and --inputs for a live run')
        accel = args.accel or source.get('accel', 'kvm')
        args.output.mkdir()
        runs = {}
        for role in ROLES:
            linux = role == 'linux'
            folder = runs[role] = args.output / role
            kernel = args.linux if linux else args.cycle / 'second/kernel'
            require(digest(kernel) == (source['runs'][role]['input'] if linux else source['kernel']),
                    'unexpected kernel')
            old = args.native / role / 'root.img'
            disk = prepare(args.inputs, old, folder, kernel, lib, disks[role] if disks else None)
            boot(args.qemu or f'qemu-system-{arch}', kernel, disk, folder / 'guest', commands(lib),
                 network=False, linux=linux, arch=arch, accel=accel, timeout=args.timeout)
        names, images = capture(evidence(args.output), runs, source, lib, accel, disks)
    print(arch, len(names), 'opt-in tests passed,', len(images), 'matching images')


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('cycle', type=Path)
    cli.add_argument('native', type=Path)
    cli.add_argument('output', type=Path)
    cli.add_argument('commit')
    cli.add_argument('tree')
    cli.add_argument('--sha256')
    cli.add_argument('--review', action='store_true', help='use the three compact evidence directories')
    cli.add_argument('--linux', type=Path)
    cli.add_argument('--inputs', type=Path)
    cli.add_argument('--accel', choices=('kvm', 'hvf', 'tcg'))
    cli.add_argument('--qemu')
    cli.add_argument('--timeout', type=int, default=7200)
    os.environ['LC_ALL'] = 'C'
    os.umask(0o077)
    main(cli.parse_args())
