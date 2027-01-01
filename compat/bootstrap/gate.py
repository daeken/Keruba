#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run the repository's entire verify.py in one boot per kernel, without outbound access."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re

from fixture import digest
import linked
from native import ROLES
from review import GUEST_RELEASE, HASH, normalize, require, review
from run import boot, check_exit, clean_fs, dialogue, machine, outputs, transcript
from verification.summary import summarize


def commands(arch, seconds):
    require(type(seconds) is int and seconds > 0, 'expected a positive Verus timeout')
    return linked.setup(arch) + [
        linked.TEE,
        'sha256sum /work/kernel',
        'git status --porcelain',
        f'KERUBA_VERUS_TIMEOUT={seconds} python3 -B verification/verify.py',
        "git fsck --full --no-progress && git rev-parse HEAD 'HEAD^{tree}'",
        'git status --porcelain',
    ]


def results(text, role, source, seconds):
    arch = source['arch']
    linux = role == 'linux'
    steps = commands(arch, seconds)
    check_exit(text, steps, linux, arch)
    blocks = outputs(text, steps)
    if linux:
        require(re.fullmatch(rf'Linux \S+ 6\.12\.121 .* {arch} GNU/Linux', blocks[0]), 'wrong Linux')
    else:
        require(blocks[0] == GUEST_RELEASE.format(arch), 'wrong Keruba')
    identity = [source['commit'], source['tree']]
    require(blocks[1].splitlines() == blocks[-2].splitlines() == identity, 'different Git checkout')
    linked.check_verifier(blocks[8], arch)
    require(blocks[-5] == source['kernel'] + '  /work/kernel', 'different release on disk')
    require(not blocks[-4] and not blocks[-1], 'dirty Git checkout')
    # The hash in the summary covers just the normalized verify.py output.
    # Hash the entire transcript separately, including command statuses.
    summary = summarize((blocks[-3] + '\n').encode(), source['commit'], include_cases=True)
    for name, data in summary['linked'].items():
        linked.check_counts(name, data, source)
    linked.check_counts('standalone', summary['standalone'], source)
    return summary


def inputs(source, role):
    require(role in ROLES, 'unknown test machine')
    original = source['runs'][role]
    return dict(arch=source['arch'], commit=source['commit'], tree=source['tree'], role=role,
                kernel=original['input'] if role == 'linux' else source['kernel'],
                disk=original['disk_after'])


def check_run(folder, source, role, *, settings=None):
    record = json.loads((folder / 'record.json').read_text())
    require(record['schema'] == 1 and record['source'] == inputs(source, role),
            'unexpected proof machine or inputs')
    require(HASH.fullmatch(record['disk_after']) and record['disk_after'] != record['source']['disk'],
            'unchanged proof disk')
    arch = source['arch']
    accel, seconds = record['accel'], record['verus_timeout']
    require(settings is None or settings == (accel, seconds), 'different execution settings')
    expected = machine(f'qemu-system-{arch}', '/boot/kernel', Path('/root.img'), False, arch, accel)
    require(record['launch'] == dict(argv=expected, lines=dialogue(commands(arch, seconds))),
            'wrong machine or proof commands')
    for kind in ('serial', 'e2fsck'):
        require(digest(folder / f'{kind}.txt') == record[kind], f'{role} {kind} changed')
    require(clean_fs((folder / 'e2fsck.txt').read_text()), 'dirty proof filesystem')
    data = results((folder / 'serial.txt').read_text(), role, source, seconds)
    require(data['log_sha256'] == record['log_sha256'], 'different verifier transcript')
    return data


def compare(reference, guest):
    # Run times, temporary directory names and concurrent diagnostic order
    # may differ. Summaries keep every case and all repeated invocations.
    require(reference.keys() == guest.keys() and all(k in reference for k in ('tests', 'rejections')),
            'missing detailed verification control')
    for key in reference:
        if key == 'log_sha256':
            continue
        if key in ('tests', 'rejections', 'linked'):
            require(reference[key].keys() == guest[key].keys(), f'different {key} suites')
            for name, value in reference[key].items():
                require(value == guest[key][name], f'{name} {key} differ from Linux')
        else:
            require(reference[key] == guest[key], f'{key} differs from Linux')


def check(folder, source, control=None):
    first = json.loads((folder / 'linux/record.json').read_text())
    settings = first['accel'], first['verus_timeout']
    linux, guest = (check_run(folder / role, source, role, settings=settings) for role in ROLES)
    compare(linux, guest)
    if control is not None:
        compare(control, linux)
    return guest


def capture(dest, run, source, role, accel, seconds):
    dest.mkdir()
    launch = json.loads((run / 'launch.json').read_text())
    row = dict(schema=1, source=inputs(source, role), launch=normalize(launch, source['arch']),
               disk_after=digest(run / 'root.img'), accel=accel, verus_timeout=seconds)
    for kind in ('serial', 'e2fsck'):
        path = dest / f'{kind}.txt'
        path.write_text(transcript(run / f'{kind}.log'))
        row[kind] = digest(path)
    report = results((dest / 'serial.txt').read_text(), role, source, seconds)
    row['log_sha256'] = report['log_sha256']
    (dest / 'record.json').write_text(json.dumps(row, indent=2, sort_keys=True) + '\n')
    check_run(dest, source, role, settings=(accel, seconds))


def execute(args, source):
    require(args.linux and args.timeout > 0, 'supply --linux and a positive timeout')
    arch = source['arch']
    accel = args.accel or source.get('accel', 'kvm')
    folder = args.output / 'evidence'
    args.output.mkdir(exist_ok=args.resume)
    folder.mkdir(exist_ok=args.resume)

    def one(role):
        run = args.output / role
        dest = folder / role
        if args.resume and (run.exists() or dest.exists()):
            require((dest / 'record.json').is_file(), f'move incomplete {role} run and evidence aside')
            check_run(dest, source, role, settings=(accel, args.verus_timeout))
            print('Rechecked', role, flush=True)
            return
        kernel = args.linux if role == 'linux' else args.cycle / 'second/kernel'
        image = args.cycle / role / 'root.img'
        identity = inputs(source, role)
        require(digest(kernel) == identity['kernel'] and digest(image) == identity['disk'],
                'unexpected source media')
        boot(args.qemu or f'qemu-system-{arch}', kernel, image, run, commands(arch, args.verus_timeout),
             network=False, linux=role == 'linux', timeout=args.timeout, arch=arch, accel=accel)
        require(digest(kernel) == identity['kernel'] and digest(image) == identity['disk'],
                'source media changed')
        capture(dest, run, source, role, accel, args.verus_timeout)
        print('Verified', role, flush=True)

    if args.jobs == 1:
        for role in ROLES:
            one(role)
    else:
        with ThreadPoolExecutor(max_workers=2) as pool:
            list(pool.map(one, ROLES))
    return folder


def main(args):
    directory = args.cycle if args.review else args.cycle / 'evidence'
    source = review(directory, args.commit, args.tree, args.sha256, expected_proofs='all')
    source.setdefault('arch', 'x86_64')
    control = json.loads(args.summary.read_text()) if args.summary else None
    if args.review:
        require(not args.resume and args.jobs == 1, 'live options with --review')
    folder = args.output if args.review else execute(args, source)
    matched = check(folder, source, control)
    print(source['arch'], 'one complete boot per kernel, all cases match')
    print(json.dumps(matched['totals'], sort_keys=True))


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('cycle', type=Path)
    cli.add_argument('output', type=Path)
    cli.add_argument('commit')
    cli.add_argument('tree')
    cli.add_argument('--sha256')
    cli.add_argument('--linux', type=Path, help='the Linux kernel used for the control build')
    cli.add_argument('--accel', choices=('kvm', 'hvf', 'tcg'))
    cli.add_argument('--qemu')
    cli.add_argument('--timeout', type=int, default=72000, help='wall seconds per VM')
    cli.add_argument('--verus-timeout', type=int, default=300, help='wall seconds per timed verifier')
    cli.add_argument('--jobs', type=int, choices=(1, 2), default=1)
    cli.add_argument('--resume', action='store_true')
    cli.add_argument('--review', action='store_true')
    cli.add_argument('--summary', type=Path, help='also require identical cases to a Linux --cases summary')
    os.umask(0o077)
    main(cli.parse_args())
