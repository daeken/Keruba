#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compile and run the kernel's Rust tests on copies of two completed build disks."""
import argparse
import filecmp
import json
import os
from pathlib import Path
import re

from cycle import debugfs
from fixture import digest
from review import GUEST_RELEASE, normalize, require, review
from run import boot, check_exit, clean_fs, dialogue, machine, outputs, transcript

ROLES = ('linux', 'second')
SUITES = ('lib', 'main')
RESULT = re.compile(
    r'^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; 0 measured; '
    r'0 filtered out; finished in [0-9.]+s$', re.M)


def commands(arch):
    # The large fixtures need a larger test thread stack. Reserving the same
    # stack for every compiler thread can exhaust guest RAM during linking.
    cargo = (f'cargo test --offline --locked --target {arch}-unknown-linux-gnu '
             '--features bootstrap --lib --bin keruba-linux')
    return [
        'uname -a',
        "cd /work/Keruba && git fsck --full --no-progress && git rev-parse HEAD 'HEAD^{tree}'",
        'export RUST_MIN_STACK=8388608 KERUBA_X86_TEST=' + ('1' if arch == 'x86_64' else '0') +
        ' CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0',
        'export CARGO_NET_OFFLINE=true && rustc -V && cargo -V',
        'export CARGO_PROFILE_TEST_CODEGEN_UNITS=1',
        'export CARGO_TARGET_DIR=/work/Keruba/target/developer-tests',
        'cd kernel/linux-net',
        cargo + ' --no-run',
        'export RUST_MIN_STACK=100663296',
        cargo + ' -- --test-threads=1 --quiet',
        'changes=$(git status --porcelain) && echo "$changes" && test -z "$changes"',
    ]


def check_log(text, role, source):
    arch = source['arch']
    linux = role == 'linux'
    steps = commands(arch)
    check_exit(text, steps, linux, arch)
    lines = text.splitlines()
    blocks = outputs(text, steps)
    require(blocks[1].splitlines() == [source['commit'], source['tree']], 'unexpected Git output')
    require(not blocks[-1].strip(), 'uncommitted changes after tests')
    if linux:
        require(any(re.fullmatch(rf'Linux \S+ 6\.12\.121 .* {arch} GNU/Linux', s)
                    for s in lines), 'unexpected Linux control')
    else:
        require(GUEST_RELEASE.format(arch) in lines, 'unexpected Keruba machine')
    require(text.count('\n' + source['commit'] + '\n' + source['tree'] + '\n') == 1,
            'unexpected source')
    for name in ('rustc', 'cargo'):
        require(any(line.startswith(name + ' 1.100.1 ') for line in lines), 'unexpected ' + name)
    require(text.count('test result:') == len(SUITES), 'missing or extra test results')
    # Only these exact Cargo paths may be passed to debugfs. Never interpolate
    # arbitrary guest output into a host command.
    root = '/work/Keruba/target/developer-tests/' + arch + '-unknown-linux-gnu/debug/build/'
    pattern = (r'^ +Running unittests \.\./linux/src/(lib|main)\.rs \((' + re.escape(root)
               + r'keruba-network/([0-9a-f]{16})/out/keruba_linux-\3)\)$')
    built, ran = blocks[7], blocks[9]
    compiled = re.findall(pattern.replace('Running', 'Executable'), built, re.M)
    executables = re.findall(pattern, ran, re.M)
    require(compiled == executables, 'ran different test executables from those built')
    counts = RESULT.findall(ran)
    started = re.findall(r'^running (\d+) tests$', ran, re.M)
    require(tuple(e[0] for e in executables) == SUITES and len(counts) == len(started) == 2,
            'expected both unfiltered test suites')
    results = {}
    for (name, path, _), (passed, ignored), total in zip(executables, counts, started, strict=True):
        require(int(passed) > 0 and int(passed) + int(ignored) == int(total), 'incomplete test result')
        results[name] = dict(path=path, passed=int(passed), ignored=int(ignored))
    return results


def capture(folder, runs, source, accel):
    """Collect the two stopped VMs and compare the full test binaries."""
    folder.mkdir()
    arch = source['arch']
    record = dict(schema=1, arch=arch, accel=accel, commit=source['commit'], tree=source['tree'],
                  runs={})
    for role in ROLES:
        run = runs[role]
        original = source['runs'][role]
        row = dict(kernel=original['input'] if role == 'linux' else source['kernel'],
                   disk=original['disk_after'])
        launch = json.loads((run / 'launch.json').read_text())
        argv = launch['argv']
        require(digest(Path(argv[argv.index('-kernel') + 1])) == row['kernel'],
                'unexpected kernel input')
        row['launch'] = normalize(launch, arch)
        for kind in ('serial', 'e2fsck'):
            path = folder / f'{role}.{kind}.txt'
            path.write_text(transcript(run / (kind + '.log')))
            row[kind] = digest(path)
        tests = check_log((folder / f'{role}.serial.txt').read_text(), role, source)
        for name, details in tests.items():
            dest = run / f'{name}.elf'
            require(not dest.exists() and not dest.is_symlink(), 'refusing to replace a test executable')
            debugfs(run / 'root.img', f'dump {details["path"]} {name}.elf', cwd=run)
            details.update(sha256=digest(dest), bytes=dest.stat().st_size)
            if role == 'second':
                require(filecmp.cmp(dest, runs['linux'] / dest.name, shallow=False),
                        f'{name} test executable differs from Linux')
        row['tests'] = tests
        record['runs'][role] = row
    (folder / 'record.json').write_text(json.dumps(record, sort_keys=True, indent=2) + '\n')
    return check_record(folder, source)


def check_record(folder, source):
    record = json.loads((folder / 'record.json').read_text())
    arch = source['arch']
    require(record['schema'] == 1 and set(record['runs']) == set(ROLES)
            and all(record[k] == source[k] for k in ('arch', 'commit', 'tree')),
            'test record does not match bootstrap')
    for role in ROLES:
        row = record['runs'][role]
        original = source['runs'][role]
        kernel = original['input'] if role == 'linux' else source['kernel']
        require(row['kernel'] == kernel and row['disk'] == original['disk_after'],
                'wrong test inputs')
        expected = machine(f'qemu-system-{arch}', '/boot/kernel', Path('/root.img'), False,
                           arch, record['accel'])
        require(row['launch'] == dict(argv=expected, lines=dialogue(commands(arch))),
                'unexpected machine or commands')
        for name in ('serial', 'e2fsck'):
            require(digest(folder / f'{role}.{name}.txt') == row[name], 'changed ' + name)
        require(clean_fs((folder / f'{role}.e2fsck.txt').read_text()), 'dirty test disk')
        tests = check_log((folder / f'{role}.serial.txt').read_text(), role, source)
        require(set(row['tests']) == set(tests), 'unexpected suite list')
        for name, info in tests.items():
            saved = row['tests'][name]
            require(all(info[k] == saved[k] for k in info) and saved['bytes'] > 0
                    and re.fullmatch('[0-9a-f]{64}', saved['sha256']), 'invalid test record')
    stats = record['runs']['second']['tests']
    require(stats == record['runs']['linux']['tests'], 'test results or executables differ')
    return stats


def main(args):
    directory = args.cycle if args.review else args.cycle / 'evidence'
    source = review(directory, args.commit, args.tree, args.sha256)
    arch = source.setdefault('arch', 'x86_64')
    if args.review:
        results = check_record(args.output, source)
    else:
        require(args.linux is not None, 'supply --linux for a live run')
        args.output.mkdir()
        runs = {}
        accel = args.accel or source.get('accel', 'kvm')
        for role in ROLES:
            linux = role == 'linux'
            run = args.output / role
            image = args.cycle / role / 'root.img'
            kernel = args.linux if linux else args.cycle / 'second/kernel'
            prior = source['runs'][role]
            require(digest(kernel) == (prior['input'] if linux else source['kernel'])
                    and digest(image) == prior['disk_after'], 'unexpected source media')
            boot(args.qemu or f'qemu-system-{arch}', kernel, image, run, commands(arch),
                 network=False, linux=linux, timeout=args.timeout, arch=arch, accel=accel)
            runs[role] = run
        results = capture(args.output / 'evidence', runs, source, accel)
    for name, result in results.items():
        print(name, result['passed'], 'passed,', result['ignored'], 'ignored,', result['sha256'])


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('cycle', type=Path, help='completed cycle directory or its evidence for --review')
    cli.add_argument('output', type=Path, help='new directory or the saved test evidence for --review')
    cli.add_argument('commit')
    cli.add_argument('tree')
    cli.add_argument('--sha256', help='expected release kernel hash')
    cli.add_argument('--review', action='store_true', help='check the saved logs without VMs')
    cli.add_argument('--linux', type=Path, help='same Linux image as the original build')
    cli.add_argument('--accel', choices=('kvm', 'hvf', 'tcg'))
    cli.add_argument('--qemu')
    cli.add_argument('--timeout', type=int, default=1800)
    os.umask(0o077)
    main(cli.parse_args())
