#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run linked proof suites, including rejection checks and native tests, in Keruba."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import shutil

from fixture import PIN, digest
from prove import FOCUS, cases as proof_cases
from review import GUEST_RELEASE, normalize, require, review
from run import boot, check_exit, clean_fs, dialogue, machine, outputs, transcript
from verification.summary import cases, counts, standalone_counts
from verification.verify import linked_at


def available(revision=None):
    return (*linked_at(revision), 'standalone')


ALL = available()
TEE = 'command -v tee || ln -s /bin/busybox /bin/tee'


def setup(arch):
    # The fixture uses the pinned compiler directly, without a rustup proxy.
    # Limit the larger stack to the test program, not the compiler or linker.
    return [
        'uname -a',
        "cd /work/Keruba && git fsck --full --no-progress && git rev-parse HEAD 'HEAD^{tree}'",
        f'export VERUS=/opt/verus/keruba-verus CARGO_TARGET_{arch.upper()}_UNKNOWN_LINUX_GNU_RUNNER=/opt/tester',
        'export CARGO_NET_OFFLINE=true CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0',
        'export CARGO_PROFILE_TEST_CODEGEN_UNITS=1 RUST_MIN_STACK=8388608 RUST_TEST_THREADS=1',
        "printf '%s\\n' '#!/bin/sh' 'export LD_LIBRARY_PATH=/opt/rust/lib RUST_MIN_STACK=16777216 VERUS_Z3_PATH=/opt/verus/z3' >\"$VERUS\"",
        "printf '%s\\n' 'exec /opt/verus/rust_verify --sysroot /opt/rust --num-threads 1 \"$@\"' >>\"$VERUS\"",
        "printf '%s\\n' '#!/bin/sh' 'export RUST_MIN_STACK=100663296' 'exec \"$@\"' >/opt/tester",
        'chmod 755 "$VERUS" /opt/tester && "$VERUS" --version',
    ]


def commands(name, arch, verus_timeout=None):
    require(name in ALL, 'unknown linked proof suite')
    prefix = ''
    if verus_timeout is not None:
        require(type(verus_timeout) is int and verus_timeout > 0, 'invalid Verus timeout')
        prefix = f'KERUBA_VERUS_TIMEOUT={verus_timeout} '
    if name == 'standalone':
        tests = [
            TEE,
            '"$VERUS" --no-cheating --crate-type=lib verification/checked_byte_end.rs',
            'python3 -B scripts/rust_tools_test.py',
            'bash scripts/authority-verify.sh',
            'bash crates/memory-plan/check.sh',
        ]
    else:
        tests = [prefix + f'python3 -B verification/{name}/verify.py']
    return setup(arch) + tests + ['git status --porcelain']


def check_verifier(text, arch):
    pin = json.loads(PIN.read_text())
    require('  Version: ' + pin['verus']['release'] in text.splitlines() and
            f"Toolchain: {pin['rust']}-{arch}-unknown-linux-gnu" in text, 'wrong verifier')


def check_counts(name, data, source):
    verified = source['runs']['boot']['verified']
    if name == 'standalone':
        require(data['byte_end_verified'] == verified['checked-byte-end'] and
                data['authority']['verified_per_run'] == [verified['authority']] * 3 and
                data['memory_plan']['verified_per_run'] == [verified['memory-plan']] * 2,
                'standalone counts differ from offline boot')
        return
    # The linked retirement script uses its second configuration only to
    # reject bad variants. The separate offline boot verifies it positively.
    # JSON records may sort object keys. The verifier uses the schedule order.
    wanted = [verified[key] for key in proof_cases(True, revision=source['commit'])
              if key.split('/')[0] == name and key != 'retirement/two-banks']
    require(data['verified_per_run'] == wanted, 'proofs differ from the offline boot')


def results(serial, name, source, verus_timeout=None):
    arch = source.get('arch', 'x86_64')
    steps = commands(name, arch, verus_timeout)
    check_exit(serial, steps, False, arch)
    blocks = outputs(serial, steps)
    require(blocks[0] == GUEST_RELEASE.format(arch), 'wrong machine')
    require(blocks[1].splitlines() == [source['commit'], source['tree']], 'wrong Git revision')
    require(not blocks[-1], 'checkout changed during proof')
    check_verifier(blocks[8], arch)
    if name == 'standalone':
        # Check the four commands independently before combining their output
        # for the same summary parser used on a native host.
        _, byte_end, tools, authority, planner = blocks[9:-1]
        require(byte_end.strip() == 'verification results:: 1 verified, 0 errors' and
                tools.rstrip().endswith('OK') and 'verification results::' not in tools,
                'missing arithmetic or tool checks')
        require(authority.startswith('== verify crates/authority/src/lib.rs') and
                planner.startswith('== verify crates/memory-plan/src/lib.rs'), 'wrong standalone suites')
        result = standalone_counts('\n'.join((byte_end, tools, authority, planner)))
        check_counts(name, result, source)
        cases(authority + '\n' + planner, result, True)
        return result
    log = blocks[-2]
    require(not re.search(r'^(error(?:\[.*?\])?:|FAILED\b|test result: FAILED)', log, re.M),
            'failed proof or test')
    data = counts(log)
    cases(log, data)
    check_counts(name, data, source)
    return data


def launch(name, arch, accel, verus_timeout):
    return dict(argv=machine(f'qemu-system-{arch}', '/boot/kernel', Path('/root.img'),
                             False, arch, accel), lines=dialogue(commands(name, arch, verus_timeout)))


def capture(folder, runs, source, accel, verus_timeout=None):
    arch = source.get('arch', 'x86_64')
    folder.mkdir()
    record = dict(schema=1, commit=source['commit'], tree=source['tree'], arch=arch, accel=accel,
                  kernel=source['kernel'], disk=source['runs']['second']['disk_after'], runs={})
    if verus_timeout is not None:
        record['verus_timeout'] = verus_timeout
    for name, run in runs.items():
        actual = json.loads((run / 'launch.json').read_text())
        argv = actual['argv']
        require(digest(Path(argv[argv.index('-kernel') + 1])) == record['kernel'], 'wrong kernel')
        row = record['runs'][name] = dict(launch=normalize(actual, arch))
        for kind in ('serial', 'e2fsck'):
            destination = folder / f'{name}.{kind}.txt'
            destination.write_text(transcript(run / (kind + '.log')))
            row[kind] = digest(destination)
        row['counts'] = results((folder / f'{name}.serial.txt').read_text(), name, source, verus_timeout)
    (folder / 'record.json').write_text(json.dumps(record, indent=2, sort_keys=True) + '\n')
    return check(folder, source, list(runs))


def check(folder, source, names, summary=None):
    record = json.loads((folder / 'record.json').read_text())
    arch = source.get('arch', 'x86_64')
    require(record['schema'] == 1 and record['arch'] == arch and
            all(record[k] == source[k] for k in ('commit', 'tree', 'kernel')) and
            record['disk'] == source['runs']['second']['disk_after'], 'wrong proof inputs')
    require(set(record['runs']) == set(names) and len(names) == len(set(names)), 'wrong suite list')
    require(set(names) <= set(available(source['commit'])), 'suite unavailable at this revision')
    if summary is not None:
        require(summary['source_revision'] == source['commit'], 'wrong Linux source revision')
    verus_timeout = record.get('verus_timeout')
    totals = {}
    for name in names:
        row = record['runs'][name]
        require(row['launch'] == launch(name, arch, record['accel'], verus_timeout), 'changed launch record')
        for kind in ('serial', 'e2fsck'):
            require(digest(folder / f'{name}.{kind}.txt') == row[kind], f'{name} {kind} changed')
        require(clean_fs((folder / f'{name}.e2fsck.txt').read_text()), f'{name} ext4 errors')
        serial = (folder / f'{name}.serial.txt').read_text()
        measured = results(serial, name, source, verus_timeout)
        require(measured == row['counts'], f'{name} counts changed')
        if summary is not None:
            control = summary[name] if name == 'standalone' else summary['linked'][name]
            require(measured == control, f'{name} differs from Linux')
            if 'tests' in summary or 'rejections' in summary:
                tests, changes = cases(serial, measured, name == 'standalone')
                require(tests == summary.get('tests', {}).get(name) and
                        changes == summary.get('rejections', {}).get(name),
                        f'{name} exercised different cases')
        totals[name] = measured
    return totals


def checkpoint(run, name, source, accel, verus_timeout, summary):
    """A saved suite can only stand in for the same VM and proof invocation."""
    folder = run / 'evidence'
    require((folder / 'record.json').is_file(), f'{run} incomplete, move it aside before retrying')
    record = json.loads((folder / 'record.json').read_text())
    require(record['accel'] == accel and record.get('verus_timeout') == verus_timeout,
            f'{name} used different execution settings')
    check(folder, source, [name], summary)
    return record


def collect(folder, names, source, accel, verus_timeout, summary):
    """Assemble exactly the requested set, including successful resumed suites."""
    output = folder / 'evidence'
    output.mkdir()
    combined = None
    for name in names:
        saved = checkpoint(folder / name, name, source, accel, verus_timeout, summary)
        if combined is None:
            combined = dict(saved, runs={})
        combined['runs'][name] = saved['runs'][name]
        for kind in ('serial', 'e2fsck'):
            file = f'{name}.{kind}.txt'
            shutil.copyfile(folder / name / 'evidence' / file, output / file)
    (output / 'record.json').write_text(json.dumps(combined, indent=2, sort_keys=True) + '\n')
    return output


def execute(args, names, source, summary):
    arch, folder = source.get('arch', 'x86_64'), args.output
    accel = args.accel or source.get('accel', 'kvm')
    kernel = args.cycle / 'second/kernel'
    image = args.cycle / 'second/root.img'
    require(names and args.jobs > 0 and args.timeout > 0, 'expected suites and positive VM limits')
    require(digest(kernel) == source['kernel'] and
            digest(image) == source['runs']['second']['disk_after'], 'wrong source media')
    folder.mkdir(exist_ok=args.resume)
    require(not (folder / 'evidence').exists(), 'output already collected, use --review')
    # Start the longest runs first. Their completion order has no bearing
    # on the order or membership of the final record.
    longest = ('futex-wake', 'handoff', 'selection', 'resource-lifetime', 'standalone', 'priority')
    order = [n for n in longest if n in names] + [n for n in names if n not in longest]
    pending = []
    for name in order:
        run = folder / name
        if args.resume and run.exists():
            checkpoint(run, name, source, accel, args.verus_timeout, summary)
            print('Rechecked', name, flush=True)
        else:
            pending.append(name)

    def one(name):
        run = folder / name
        steps = commands(name, arch, args.verus_timeout)
        boot(args.qemu or f'qemu-system-{arch}', kernel, image, run, steps,
             network=False, linux=False, timeout=args.timeout, arch=arch, accel=accel)
        capture(run / 'evidence', {name: run}, source, accel, args.verus_timeout)
        checkpoint(run, name, source, accel, args.verus_timeout, summary)
        if args.discard_images:
            # Only the newly created and successfully checked private copy.
            (run / 'root.img').unlink()
        print('Completed', name, flush=True)

    if args.jobs == 1:
        for name in pending:
            one(name)
    elif pending:
        with ThreadPoolExecutor(max_workers=min(args.jobs, len(pending))) as pool:
            list(pool.map(one, pending))
    require(digest(kernel) == source['kernel'] and
            digest(image) == source['runs']['second']['disk_after'], 'source media changed')
    return collect(folder, names, source, accel, args.verus_timeout, summary)


def main(args):
    directory = args.cycle if args.review else args.cycle / 'evidence'
    source = review(directory, args.commit, args.tree, args.sha256, expected_proofs='all')
    suites = available(source['commit'])
    names = suites if args.all else (args.suite or FOCUS)
    require(set(names) <= set(suites), 'suite unavailable at this revision')
    require(len(names) == len(set(names)), 'duplicate suite')
    summary = json.loads(args.summary.read_text()) if args.summary else None
    if summary is not None:
        require(summary['source_revision'] == source['commit'], 'wrong Linux source revision')
    if args.review:
        require(not args.discard_images and not args.resume and args.jobs == 1,
                'live run options cannot be used with --review')
        folder = args.output
    else:
        folder = execute(args, names, source, summary)
    for name, row in check(folder, source, names, summary).items():
        if name == 'standalone':
            print(name, row['tool_tests_passed'], 'tool tests,',
                  row['authority']['host_tests_passed'], 'authority tests,',
                  row['memory_plan']['host_tests_passed'], 'planner tests passed')
            continue
        print(name, sum(row['verified_per_run']), 'verified,', row['mutations_rejected'],
              'mutations rejected,', row['host_tests_passed'], 'native tests passed')


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('cycle', type=Path)
    cli.add_argument('output', type=Path)
    cli.add_argument('commit')
    cli.add_argument('tree')
    cli.add_argument('--sha256')
    suites = cli.add_mutually_exclusive_group()
    suites.add_argument('--suite', choices=ALL, action='append', help='repeatable, defaults to memory suites')
    suites.add_argument('--all', action='store_true', help='all linked suites and standalone checks')
    cli.add_argument('--summary', type=Path, help='compare each suite with a verification/summary.py record')
    cli.add_argument('--review', action='store_true', help='use the two compact evidence directories')
    cli.add_argument('--jobs', type=int, default=1, help='maximum concurrent proof VMs')
    cli.add_argument('--resume', action='store_true', help='recheck successful suites and start missing ones')
    cli.add_argument('--discard-images', action='store_true', help='discard each new VM disk after checking it')
    cli.add_argument('--accel', choices=('kvm', 'hvf', 'tcg'))
    cli.add_argument('--qemu')
    cli.add_argument('--verus-timeout', type=int, help='seconds per timed verifier process')
    cli.add_argument('--timeout', type=int, default=3600, help='maximum seconds per VM')
    os.umask(0o077)
    main(cli.parse_args())
