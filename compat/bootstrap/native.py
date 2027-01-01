#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compile and run the kernel's Rust tests on copies of two completed build disks."""
import argparse
import filecmp
import hashlib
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


def commands(arch, *, named=True, explicit_format=False):
    # The large fixtures need a larger test thread stack. Reserving the same
    # stack for every compiler thread can exhaust guest RAM during linking.
    cargo = (f'cargo test --offline --locked --target {arch}-unknown-linux-gnu '
             '--features bootstrap --lib --bin keruba-linux')
    # The fixture uses a 160-column terminal. Bash horizontally scrolls
    # long inputs, hiding the start of the command from serial review.
    # Rust already defaults to pretty output. Keep old echoes reviewable.
    display = ('--format pretty ' if explicit_format else '') + '--color never'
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
        cargo + ' -- --test-threads=1 ' + (display if named else '--quiet'),
        'changes=$(git status --porcelain) && echo "$changes" && test -z "$changes"',
    ]


def identities(output, passed, ignored):
    # Preserve expected-panic flags and ignore reasons. Rust may change test
    # ordering, but no individual entry can be repeated or substituted.
    pattern = re.compile(r'test ([\w:]+)(?: - should panic)? \.\.\. (ok|ignored(?:, .+)?)')
    rows, skipped, seen = [], [], set()
    for line in output.splitlines():
        if not line.startswith('test ') or line.startswith('test result:'):
            continue
        match = pattern.fullmatch(line)
        require(match and match[1] not in seen, 'invalid or duplicate native test name')
        seen.add(match[1])
        rows.append(line)
        if match[2] != 'ok':
            skipped.append(match[1])
    require(len(skipped) == ignored and len(rows) == passed + ignored, 'missing native test names')
    canonical = '\n'.join(sorted(rows)) + '\n'
    return dict(cases_sha256=hashlib.sha256(canonical.encode()).hexdigest(),
                ignored_names=sorted(skipped))


def check_log(text, role, source, *, named=True, explicit_format=False):
    arch = source['arch']
    linux = role == 'linux'
    steps = commands(arch, named=named, explicit_format=explicit_format)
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
    positions = [match.start() for match in re.finditer(pattern, ran, re.M)]
    require(tuple(e[0] for e in executables) == SUITES, 'expected both unfiltered test suites')
    require(not re.search(r'^(running \d+ tests|test )', ran[:positions[0]], re.M),
            'test output before execution')
    results = {}
    for index, (name, path, _) in enumerate(executables):
        end = positions[index + 1] if index + 1 < len(positions) else None
        part = ran[positions[index]:end]
        counts = list(RESULT.finditer(part))
        started = list(re.finditer(r'^running (\d+) tests$', part, re.M))
        require(len(counts) == len(started) == 1 and counts[0].start() > started[0].end(),
                'expected one result per unfiltered test suite')
        passed, ignored = map(int, counts[0].groups())
        require(passed > 0 and passed + ignored == int(started[0][1]), 'incomplete test result')
        tests = results[name] = dict(path=path, passed=passed, ignored=ignored)
        if named:
            require(not re.search(r'^test ', part[:started[0].start()] + part[counts[0].end():], re.M),
                    'test outside its suite')
            tests.update(identities(part[started[0].end():counts[0].start()], passed, ignored))
    return results


def capture(folder, runs, source, accel):
    """Collect the two stopped VMs and compare the full test binaries."""
    folder.mkdir()
    arch = source['arch']
    record = dict(schema=3, arch=arch, accel=accel, commit=source['commit'], tree=source['tree'],
                  runs={})
    for role in ROLES:
        run = runs[role]
        original = source['runs'][role]
        row = dict(kernel=original['input'] if role == 'linux' else source['kernel'],
                   disk=original['disk_after'], disk_after=digest(run / 'root.img'))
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


def checked_run(folder, source, *, require_names=False, require_disks=False):
    record = json.loads((folder / 'record.json').read_text())
    arch = source['arch']
    named = record['schema'] in (2, 3)
    options = dict(named=named, explicit_format=record['schema'] == 2)
    require(type(record['schema']) is int and (named or (record['schema'] == 1 and not require_names)),
            'expected named test evidence')
    require(not require_disks or record['schema'] == 3, 'missing stopped test disk hashes')
    require(set(record['runs']) == set(ROLES)
            and all(record[k] == source[k] for k in ('arch', 'commit', 'tree')),
            'test record does not match bootstrap')
    for role in ROLES:
        row = record['runs'][role]
        original = source['runs'][role]
        kernel = original['input'] if role == 'linux' else source['kernel']
        require(row['kernel'] == kernel and row['disk'] == original['disk_after'],
                'wrong test inputs')
        if record['schema'] == 3:
            require(re.fullmatch('[0-9a-f]{64}', row.get('disk_after', '')) and
                    row['disk_after'] != row['disk'], 'invalid stopped test disk')
        expected = machine(f'qemu-system-{arch}', '/boot/kernel', Path('/root.img'), False,
                           arch, record['accel'])
        require(row['launch'] == dict(argv=expected, lines=dialogue(commands(arch, **options))),
                'unexpected machine or commands')
        for name in ('serial', 'e2fsck'):
            require(digest(folder / f'{role}.{name}.txt') == row[name], 'changed ' + name)
        require(clean_fs((folder / f'{role}.e2fsck.txt').read_text()), 'dirty test disk')
        tests = check_log((folder / f'{role}.serial.txt').read_text(), role, source, **options)
        require(set(row['tests']) == set(tests), 'unexpected suite list')
        for name, info in tests.items():
            saved = row['tests'][name]
            require(set(saved) == set(info) | {'bytes', 'sha256'} and
                    all(info[k] == saved[k] for k in info) and saved['bytes'] > 0
                    and re.fullmatch('[0-9a-f]{64}', saved['sha256']), 'invalid test record')
    stats = record['runs']['second']['tests']
    require(stats == record['runs']['linux']['tests'], 'test results or executables differ')
    return record


def check_record(folder, source, *, require_names=False):
    record = checked_run(folder, source, require_names=require_names)
    return record['runs']['second']['tests']


def main(args):
    directory = args.cycle if args.review else args.cycle / 'evidence'
    source = review(directory, args.commit, args.tree, args.sha256)
    arch = source.setdefault('arch', 'x86_64')
    if args.review:
        results = check_record(args.output, source, require_names=args.require_names)
        if 'cases_sha256' not in results['lib']:
            print('Legacy run with counts and executables only')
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
    cli.add_argument('--require-names', action='store_true', help='reject legacy counts-only records')
    cli.add_argument('--linux', type=Path, help='same Linux image as the original build')
    cli.add_argument('--accel', choices=('kvm', 'hvf', 'tcg'))
    cli.add_argument('--qemu')
    cli.add_argument('--timeout', type=int, default=1800)
    os.umask(0o077)
    main(cli.parse_args())
