#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Use a rebuilt kernel to clone the complete history, rebuild and review earlier results."""

import argparse
import json
import os
from pathlib import Path

from cycle import extract, extract_downloads, inspect_base
from fixture import digest
from review import (COMMIT, GUEST_RELEASE, HASH, REMOTE, TARGETS, archives, check_downloads,
                    compiled_packages, normalize, require, review)
from run import boot, check_exit, clean_fs, dialogue, machine, outputs, transcript


def commands(arch, revision):
    option = '--x86_64 ' if arch == 'x86_64' else ''
    return [
        'set -e',
        'uname -a',
        'test ! -e Keruba && test ! -e "$CARGO_HOME/registry" && cat /etc/hosts',
        'git clone --quiet ' + REMOTE,
        'cd /work/Keruba',
        'git checkout --quiet --detach ' + revision,
        'git remote get-url origin',
        "git rev-parse HEAD 'HEAD^{tree}' --is-shallow-repository",
        'git rev-list --count HEAD',
        'git fsck --no-progress --no-dangling --full',
        'git status --porcelain',
        'cargo fetch --locked --manifest-path kernel/linux-net/Cargo.toml',
        'sha256sum /opt/cargo/registry/cache/*/*.crate',
        'export CARGO_NET_OFFLINE=true',
        f'out=$(bash scripts/linux_build.sh {option}--bootstrap) && echo "$out"',
        'cp "$out" /work/kernel && sync && sha256sum /work/kernel',
        'git status --porcelain',
    ]


def replay():
    return [
        'set -e', 'uname -a', 'cd /work/Keruba', 'sha256sum /work/kernel',
        "git rev-parse HEAD 'HEAD^{tree}' --is-shallow-repository",
        'git rev-list --count HEAD',
        'python3 -B compat/results/bootstrap-20270101/check.py --git',
        'git status --porcelain',
    ]


def check_log(text, stage, source, commit, tree, count, expected):
    require(stage in ('build', 'again'), 'unknown history stage')
    arch = source['arch']
    build = stage == 'build'
    steps = commands(arch, commit) if build else replay()
    check_exit(text, steps, False, arch)
    blocks = outputs(text, steps)
    require(blocks[1] == GUEST_RELEASE.format(arch), 'wrong developer kernel')
    identity = 7 if build else 4
    require(blocks[identity].splitlines() == [commit, tree, 'false'] and
            blocks[identity + 1] == str(count), 'missing Git history or wrong revision')
    require(not blocks[0] and not blocks[-1], 'unexpected shell output or dirty checkout')
    artifact = source['kernel'] + '  /work/kernel'
    if build:
        require(blocks[2] == '127.0.0.1 localhost' and blocks[6] == REMOTE, 'unexpected hosts or origin')
        require(all(not blocks[i] for i in (3, 4, 5, 9, 10, 13)), 'unexpected Git or shell output')
        check_downloads(blocks[11].splitlines(), checksums=blocks[12].splitlines())
        lines = blocks[14].splitlines()
        require(lines and lines[-1] == TARGETS[arch] and blocks[15] == artifact, 'wrong release artifact')
        compiled_packages(lines[:-1], arch)
    else:
        require(not blocks[2] and blocks[3] == artifact, 'different kernel after reboot')
        require(blocks[6] + '\n' == expected, 'guest Git review differs from the host')


def check(folder, source, commit, tree, count, expected):
    """Only accept a new checkout that produces the same release bytes as its seed."""
    record = json.loads((folder / 'record.json').read_text())
    arch = source['arch']
    require(record['schema'] == 1 and record['seed'] == source['commit'] and
            record['arch'] == arch and record['kernel'] == source['kernel'], 'wrong seed kernel')
    require(COMMIT.fullmatch(commit) and COMMIT.fullmatch(tree) and type(count) is int and count > 1 and
            (record['commit'], record['tree'], record['count']) == (commit, tree, count), 'wrong checkout')
    require(expected and expected.endswith('Git objects, source trees, locked inputs and version edits '
                                           'match the recorded builds\n'), 'missing Git control')
    require(set(record['runs']) == {'build', 'again'}, 'incomplete boots')
    disk = source['runs']['second']['disk_before']
    for stage, steps in (('build', commands(arch, commit)), ('again', replay())):
        row = record['runs'][stage]
        build = stage == 'build'
        require(row['disk_before'] == disk and HASH.fullmatch(row['disk_after']) and
                row['disk_after'] != disk, 'wrong input or output disk')
        disk = row['disk_after']
        argv = machine(f'qemu-system-{arch}', '/boot/kernel', Path('/root.img'), build, arch, record['accel'])
        require(row['launch'] == dict(argv=argv, lines=dialogue(steps)), 'different machine or commands')
        for kind in ('serial', 'e2fsck'):
            path = folder / f'{stage}.{kind}.txt'
            require(row[kind] == digest(path), f'{stage} {kind} changed')
        require(clean_fs((folder / f'{stage}.e2fsck.txt').read_text()), 'dirty disk')
        if build:
            require(row['target'] == row['output'] == record['kernel'] and row['bytes'] == source['bytes']
                    and row['crates'] == archives(), 'different build or downloads')
        check_log((folder / f'{stage}.serial.txt').read_text(), stage, source, commit, tree, count, expected)
    return record


def capture(work, source, commit, tree, count, accel, expected):
    folder = work / 'evidence'
    folder.mkdir()
    runs = {}
    disk = source['runs']['second']['disk_before']
    for stage in ('build', 'again'):
        run = work / stage
        launch = normalize(json.loads((run / 'launch.json').read_text()), source['arch'])
        row = dict(launch=launch, disk_before=disk, disk_after=digest(run / 'root.img'))
        disk = row['disk_after']
        for kind in ('serial', 'e2fsck'):
            path = folder / f'{stage}.{kind}.txt'
            path.write_text(transcript(run / (kind + '.log')))
            row[kind] = digest(path)
        if stage == 'build':
            row.update(output=digest(run / 'kernel'), target=digest(run / 'cargo.kernel'),
                       bytes=(run / 'kernel').stat().st_size, crates=extract_downloads(run))
        runs[stage] = row
    record = dict(schema=1, seed=source['commit'], commit=commit, tree=tree, count=count, arch=source['arch'],
                  accel=accel, kernel=source['kernel'], runs=runs)
    (folder / 'record.json').write_text(json.dumps(record, sort_keys=True, indent=2) + '\n')
    return check(folder, source, commit, tree, count, expected)


def execute(args):
    require(args.outbound, 'the first boot must be allowed to clone GitHub')
    require(args.count > 1 and HASH.fullmatch(args.sha256), 'expected commit count and kernel SHA-256')
    require(COMMIT.fullmatch(args.commit) and COMMIT.fullmatch(args.tree), 'expected full Git IDs')
    seed = args.cycle / 'evidence'
    original = json.loads((seed / 'record.json').read_text())
    source = review(seed, original['commit'], original['tree'], args.sha256,
                    expected_cold=True, expected_proofs='all')
    arch, accel = source['arch'], args.accel or source['accel']
    expected = args.control.read_text()
    kernel = args.cycle / 'second/kernel'
    require(digest(kernel) == source['kernel'], 'wrong boot kernel')
    inspect_base(args.image, json.loads((seed / 'tools.json').read_text()), 'all', arch)
    args.output.mkdir()
    build = args.output / 'build'
    qemu = args.qemu or f'qemu-system-{arch}'
    options = dict(linux=False, timeout=args.timeout, arch=arch, accel=accel)
    text = boot(qemu, kernel, args.image, build, commands(arch, args.commit), network=True, **options)
    check_log(text, 'build', source, args.commit, args.tree, args.count, expected)
    result = extract(build, args.commit, arch, kernel)
    boot(qemu, result, build / 'root.img', args.output / 'again', replay(), network=False, **options)
    require(digest(args.image) == source['runs']['second']['disk_before'] and
            digest(kernel) == source['kernel'], 'original media changed')
    capture(args.output, source, args.commit, args.tree, args.count, accel, expected)
    print(arch, args.count, 'commits, identical release, guest Git review matches the host')


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('cycle', type=Path, help='completed cold cycle used to boot the new build')
    cli.add_argument('image', type=Path, help='empty developer disk from that cycle')
    cli.add_argument('output', type=Path)
    cli.add_argument('commit', help='trusted public revision with the same kernel and a Git reviewer')
    cli.add_argument('tree')
    cli.add_argument('count', type=int, help='expected git rev-list --count HEAD')
    cli.add_argument('control', type=Path, help='output of the host check.py --git at the new revision')
    cli.add_argument('--sha256', required=True, help='expected kernel SHA-256')
    cli.add_argument('--outbound', action='store_true')
    cli.add_argument('--qemu')
    cli.add_argument('--accel', choices=('hvf', 'kvm', 'tcg'))
    cli.add_argument('--timeout', type=int, default=2700)
    os.umask(0o077)
    execute(cli.parse_args())
