#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Change the version string on a private checkout, boot it, revert it and boot again."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets

from cycle import debugfs, extract
from fixture import digest
from review import GUEST_RELEASE, HASH, TARGETS, normalize, require, review
from run import boot, check_exit, clean_fs, dialogue, machine, outputs, transcript

STEPS = ('edit', 'restore', 'boot')
FILE = 'kernel/linux/src/system.rs'
VERSION = 'Keruba Linux personality'
DECL = 'pub(crate) const UTS_VERSION: &str = "' + VERSION + '";'


def label(token):
    require(isinstance(token, str) and re.fullmatch('[0-9a-f]{16}', token), 'expected a 16-digit rebuild label')
    return 'Keruba rebuild ' + token


def change(original, token):
    require(original.count(DECL) == 1 and token not in original, 'unexpected original version')
    return original.replace(DECL, DECL.replace(VERSION, label(token)))


def commands(stage, arch, token):
    require(stage in STEPS, 'unknown rebuild stage')
    steps = [
        'uname -a', 'uname -v', 'cat /proc/version',
        "cd /work/Keruba && git fsck --full --no-progress && git rev-parse HEAD 'HEAD^{tree}'",
        'export CARGO_NET_OFFLINE=true && rustc -V && cargo -V',
        f'p={FILE} && sha256sum /work/kernel "$p"',
        'git status --porcelain',
    ]
    if stage == 'boot':
        return steps
    option = '--x86_64 ' if arch == 'x86_64' else ''
    script = f'/^pub(crate) const UTS_VERSION:/s/{VERSION}/{label(token)}/'
    edit = f"/bin/busybox sed -i '{script}' \"$p\""
    return steps + [
        edit if stage == 'edit' else 'git restore --worktree -- "$p"',
        'git --no-pager diff --no-color --unified=0 -- "$p"',
        f'out=$(bash scripts/linux_build.sh {option}--bootstrap) && echo "$out"',
        'cp "$out" /work/kernel && sync && sha256sum /work/kernel "$p"',
        'git status --porcelain',
    ]


def check_log(serial, source, record, stage):
    arch = source['arch']
    tagged = label(record['token'])
    steps = commands(stage, arch, record['token'])
    check_exit(serial, steps, False, arch)
    out = outputs(serial, steps)
    # The label must be observable before the first command that can change a file.
    modified = stage == 'restore'
    running = tagged if modified else VERSION
    require(out[:3] == [GUEST_RELEASE.format(arch).replace(VERSION, running), running,
                         'Linux version 6.12.121-keruba ' + running], 'wrong running version')
    require(out[3].splitlines() == [source['commit'], source['tree']], 'wrong Git identity')
    tools = out[4].splitlines()
    require(len(tools) == 2 and tools[0].startswith('rustc 1.100.1 ') and
            tools[1].startswith('cargo 1.100.1 '), 'wrong compiler or Cargo')

    def hashes(changed):
        kernel = record['marked_kernel'] if changed else source['kernel']
        file = record['marked_file'] if changed else record['original_file']
        return [kernel + '  /work/kernel', file + '  ' + FILE]

    dirty = ' M ' + FILE
    require(out[5].splitlines() == hashes(modified) and out[6] == (dirty if modified else ''),
            'wrong initial files or checkout state')
    if stage == 'boot':
        return
    require(not out[7], 'unexpected output while changing the source')
    if stage == 'edit':
        patch = out[8].splitlines()
        require(len(patch) == 7 and patch[0] == f'diff --git a/{FILE} b/{FILE}' and
                re.fullmatch(r'index [0-9a-f]+\.\.[0-9a-f]+ 100644', patch[1]) and
                patch[2:4] == [f'--- a/{FILE}', f'+++ b/{FILE}'] and
                re.match(r'^@@ -(\d+) \+\1 @@', patch[4]) and
                patch[5:] == ['-' + DECL, '+' + DECL.replace(VERSION, tagged)],
                'unexpected source change')
    else:
        require(not out[8], 'unrestored source')
    build = out[9].splitlines()
    require(build and build[-1] == TARGETS[arch] and
            '   Compiling keruba-network v0.1.0 (/work/Keruba/kernel/linux-net)' in build and
            any('Finished ' in line and 'release' in line and '[optimized]' in line
                for line in build), 'missing fresh compiler output')
    require(out[10].splitlines() == hashes(not modified) and out[11] == ('' if modified else dirty),
            'unexpected rebuilt kernel or source')


def check(folder, source):
    record = json.loads((folder / 'record.json').read_text())
    require(record['schema'] == 1 and set(record['runs']) == set(STEPS) and
            all(record[k] == source[k] for k in ('arch', 'commit', 'tree', 'kernel')),
            'unexpected rebuild source')
    arch = record['arch']
    require(all(HASH.fullmatch(record[k]) for k in ('marked_kernel', 'original_file', 'marked_file'))
            and record['marked_kernel'] != source['kernel']
            and record['original_file'] != record['marked_file'], 'missing distinct output')
    disk = source['runs']['second']['disk_after']
    for stage in STEPS:
        row = record['runs'][stage]
        kernel = record['marked_kernel'] if stage == 'restore' else source['kernel']
        require(row['input'] == kernel and row['disk_before'] == disk and HASH.fullmatch(row['disk_after']),
                'wrong kernel or disk chain')
        if stage != 'boot':
            output = record['marked_kernel'] if stage == 'edit' else source['kernel']
            require(row['output'] == row['target'] == output and row['disk_after'] != disk and
                    type(row['bytes']) is int and row['bytes'] > 0 and
                    (stage == 'edit' or row['bytes'] == source['bytes']), 'wrong compiler artifact')
        disk = row['disk_after']
        argv = machine(f'qemu-system-{arch}', '/boot/kernel', Path('/root.img'), False,
                       arch, record['accel'])
        require(row['launch'] == dict(argv=argv, lines=dialogue(commands(stage, arch, record['token']))),
                'unexpected machine or commands')
        for name in ('serial', 'e2fsck'):
            require(row[name] == digest(folder / f'{stage}.{name}.txt'), f'{stage} {name} changed')
        require(clean_fs((folder / f'{stage}.e2fsck.txt').read_text()), 'dirty guest disk')
        check_log((folder / f'{stage}.serial.txt').read_text(), source, record, stage)
    return record


def rebuild(args, source):
    arch = source['arch']
    accel = args.accel or source['accel']
    base = args.cycle / 'second'
    image, kernel = base / 'root.img', base / 'kernel'
    require(digest(image) == source['runs']['second']['disk_after'] and
            digest(kernel) == source['kernel'], 'wrong source media')
    # Pick the string only after the original kernel has been built and checked.
    token = secrets.token_hex(8)
    require(token.encode() not in kernel.read_bytes(), 'label present in the original kernel')
    original = debugfs(image, 'cat /work/Keruba/' + FILE)
    changed = change(original, token)
    record = dict(schema=1, commit=source['commit'], tree=source['tree'], kernel=source['kernel'],
                  arch=arch, accel=accel, token=token, runs={},
                  original_file=hashlib.sha256(original.encode()).hexdigest(),
                  marked_file=hashlib.sha256(changed.encode()).hexdigest())
    args.output.mkdir()
    folder = args.output / 'evidence'
    folder.mkdir()
    for stage in STEPS:
        run = args.output / stage
        row = record['runs'][stage] = dict(input=digest(kernel), disk_before=digest(image))
        boot(args.qemu or f'qemu-system-{arch}', kernel, image, run, commands(stage, arch, token),
             network=False, linux=False, timeout=args.timeout, arch=arch, accel=accel)
        image = run / 'root.img'
        row['disk_after'] = digest(image)
        actual = json.loads((run / 'launch.json').read_text())
        require(digest(Path(actual['argv'][actual['argv'].index('-kernel') + 1])) == row['input'],
                'wrong VM kernel')
        row['launch'] = normalize(actual, arch)
        for name in ('serial', 'e2fsck'):
            path = folder / f'{stage}.{name}.txt'
            path.write_text(transcript(run / f'{name}.log'))
            row[name] = digest(path)
        require(debugfs(image, 'cat /work/Keruba/' + FILE) == (changed if stage == 'edit' else original),
                'unexpected persisted Rust source')
        if stage != 'boot':
            kernel = extract(run, source['commit'], arch, None if stage == 'edit' else base / 'kernel')
            row.update(output=digest(kernel), target=digest(run / 'cargo.kernel'), bytes=kernel.stat().st_size)
            if stage == 'edit':
                record['marked_kernel'] = row['output']
                require(row['output'] != source['kernel'], 'unchanged kernel after edit')
            require((token.encode() in kernel.read_bytes()) == (stage == 'edit'), 'wrong kernel label')
        check_log((folder / f'{stage}.serial.txt').read_text(), source, record, stage)
    require(digest(base / 'root.img') == source['runs']['second']['disk_after'] and
            digest(base / 'kernel') == source['kernel'], 'source media changed')
    (folder / 'record.json').write_text(json.dumps(record, indent=2, sort_keys=True) + '\n')
    return check(folder, source)


def main(args):
    directory = args.cycle if args.review else args.cycle / 'evidence'
    source = review(directory, args.commit, args.tree, args.sha256)
    source.setdefault('arch', 'x86_64')
    source.setdefault('accel', 'kvm')
    record = check(args.output, source) if args.review else rebuild(args, source)
    print(source['arch'], label(record['token']), 'booted, restored and rebooted', source['kernel'])


if __name__ == '__main__':
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('cycle', type=Path)
    cli.add_argument('output', type=Path)
    cli.add_argument('commit')
    cli.add_argument('tree')
    cli.add_argument('--sha256')
    cli.add_argument('--review', action='store_true')
    cli.add_argument('--qemu')
    cli.add_argument('--accel', choices=('kvm', 'hvf', 'tcg'))
    cli.add_argument('--timeout', type=int, default=2400)
    os.umask(0o077)
    main(cli.parse_args())
