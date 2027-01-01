#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build in Linux, build twice in Keruba, then boot and test the final kernel.

Only the three build guests have outbound access. Keep tools, base image,
guest source and kernels trusted. Run QEMU as an ordinary user.
"""

import argparse
import filecmp
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

from fixture import SIZE, digest
from review import (CACHE, COMMIT, REMOTE, STAGES, TARGETS, archives, check_serial, check_tools, commands,
                    normalize, require, review)
from run import ARCHES, boot


def debugfs(root, command, cwd=None):
    return subprocess.check_output(['debugfs', '-R', command, root.absolute()], cwd=cwd, text=True,
                                   stderr=subprocess.PIPE)


def inspect_base(image, manifest, proofs, arch):
    check_tools(manifest, arch, proofs)
    require(image.stat().st_size == SIZE and digest(image) == manifest['image'],
            'developer disk does not match manifest')
    entries = debugfs(image, 'ls -p /work').splitlines()
    require(sorted(x.split('/')[5] for x in entries if x) == ['.', '..'], 'work must be empty')
    if manifest.get('cold'):
        entries = debugfs(image, 'ls -p /opt/cargo').splitlines()
        require(sorted(x.split('/')[5] for x in entries if x) == ['.', '..'], 'Cargo home must be empty')
        require(debugfs(image, 'cat /etc/hosts') == '127.0.0.1 localhost\n' and
                debugfs(image, 'cat /etc/resolv.conf') == 'nameserver 10.0.2.3\n', 'unexpected guest resolver')
    for name in ('build.sh', 'console.sh'):
        require(debugfs(image, 'cat /opt/' + name) == Path(__file__).with_name(name).read_text(),
                f'on-disk {name} differs from the runner')


def check_image(kernel, arch):
    with kernel.open('rb') as f:
        header = f.read(64)
    require(len(header) == 64, 'short kernel header')
    if arch == 'aarch64':
        require(header[56:60] == b'ARM\x64' and int.from_bytes(header[8:16], 'little') == 0x80000
                and int.from_bytes(header[16:24], 'little') >= kernel.stat().st_size,
                'not the Arm64 Image')
    else:
        require(header.startswith(b'\x7fELF\x02\x01') and header[16:20] == b'\x02\x00\x3e\x00'
                and int.from_bytes(header[24:32], 'little') == 0x100000, 'not the x86-64 PVH ELF')


def extract(run, commit, arch, reference=None):
    root = run / 'root.img'
    require(debugfs(root, 'cat /work/Keruba/.git/HEAD').strip() == commit, 'wrong persisted HEAD')
    config = debugfs(root, 'cat /work/Keruba/.git/config')
    require([s.strip() for s in config.splitlines() if s.strip().startswith('url = ')]
            == ['url = ' + REMOTE], 'wrong Git origin')
    for path, name in (('/work/kernel', 'kernel'), (TARGETS[arch], 'cargo.kernel')):
        debugfs(root, f'dump {path} {name}', cwd=run)
    kernel = run / 'kernel'
    check_image(kernel, arch)
    require(filecmp.cmp(kernel, run / 'cargo.kernel', shallow=False), 'copy differs from build output')
    if reference is not None:
        require(filecmp.cmp(kernel, reference, shallow=False), 'guest differs from reference kernel')
    return kernel


def extract_downloads(run):
    image = run / 'root.img'
    expected = archives()
    entries = debugfs(image, 'ls -p ' + CACHE.rstrip('/')).splitlines()
    require(sorted(x.split('/')[5] for x in entries if x) == sorted(['.', '..', *expected]),
            'different persisted Cargo archive list')
    with TemporaryDirectory(dir=run) as directory:
        for name, sha in expected.items():
            debugfs(image, f'dump {CACHE}{name} {name}', cwd=directory)
            require(digest(Path(directory) / name) == sha, f'wrong persisted {name}')
    return expected


def cycle(args):
    require(COMMIT.fullmatch(args.commit) and COMMIT.fullmatch(args.tree), 'supply full Git IDs')
    require(args.outbound, 'the build guests need --outbound for a public GitHub clone')
    arch = args.arch
    accel = args.accel or ('hvf' if arch == 'aarch64' and sys.platform == 'darwin' else 'kvm')
    qemu = args.qemu or f'qemu-system-{arch}'
    args.output.mkdir()
    evidence = args.output / 'evidence'
    evidence.mkdir()
    manifest_path = evidence / 'tools.json'
    shutil.copyfile(args.image.with_suffix('.json'), manifest_path)
    tools = json.loads(manifest_path.read_text())
    require(tools.get('cold', False) == args.cold, 'select --cold only for an empty-cache image')
    inspect_base(args.image, tools, args.proofs, arch)
    runs = {}
    record = dict(schema=1, commit=args.commit, tree=args.tree, proofs=args.proofs,
                  manifest=digest(manifest_path), arch=arch, accel=accel, runs=runs)
    kernel, base, reference = args.linux, args.image, args.reference
    for stage in STAGES:
        run = args.output / stage
        build = stage != 'boot'
        row = dict(input=digest(kernel), disk_before=tools['image'] if build else digest(base))
        serial = boot(qemu, kernel, base, run, commands(stage, args.commit, args.proofs, cold=args.cold),
                      network=build, linux=stage == 'linux', arch=arch, accel=accel,
                      timeout=args.build_timeout if build else args.proof_timeout)
        row['launch'] = normalize(json.loads((run / 'launch.json').read_text()), arch)
        row['disk_after'] = digest(run / 'root.img')
        for name, text in [('serial', serial), ('e2fsck', (run / 'e2fsck.log').read_text())]:
            path = evidence / f'{stage}.{name}.txt'
            path.write_text(text)
            row[name] = digest(path)
        if build:
            kernel = extract(run, args.commit, arch, reference)
            if args.cold:
                row['crates'] = extract_downloads(run)
            if stage == 'linux':
                reference = kernel
                record.update(kernel=digest(kernel), bytes=kernel.stat().st_size)
            row.update(output=digest(kernel), target=digest(run / 'cargo.kernel'),
                       bytes=kernel.stat().st_size)
            print(stage, 'compiled', row['output'], flush=True)
        row['verified'] = check_serial(serial, stage, args.commit, args.tree,
                                       record['kernel'], args.proofs, arch, cold=args.cold)
        if stage == 'second':
            # Proof inputs are the very checkout used for the last rebuild.
            # Copy that disk, keeping the prior ext4 evidence immutable.
            base = run / 'root.img'
        runs[stage] = row
    require(digest(args.image) == tools['image'], 'base disk changed')
    (evidence / 'record.json').write_text(json.dumps(record, sort_keys=True, indent=2) + '\n')
    review(evidence, args.commit, args.tree, digest(reference),
           expected_arch=arch, expected_proofs=args.proofs, expected_cold=args.cold)
    print('Verified two generations and booted the second', record['kernel'], flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('linux', type=Path, help='Linux 6.12.121 reference bzImage or Image')
    parser.add_argument('image', type=Path, help='unused developer disk from image.py or arm_image.py')
    parser.add_argument('output', type=Path, help='new directory for disks, artifacts and logs')
    parser.add_argument('commit', help='trusted public Git commit, 40 characters')
    parser.add_argument('tree', help='expected root tree for that commit, 40 characters')
    parser.add_argument('--reference', type=Path, help='also compare with this known developer kernel')
    parser.add_argument('--proofs', choices=('none', 'memory', 'all'), default='memory')
    parser.add_argument('--outbound', action='store_true', help='give the three build VMs network access')
    parser.add_argument('--cold', action='store_true', help='require guest DNS and fetch locked crates from crates.io')
    parser.add_argument('--build-timeout', type=int, default=900)
    parser.add_argument('--proof-timeout', type=int, default=3600)
    parser.add_argument('--arch', choices=ARCHES, default='x86_64')
    parser.add_argument('--accel', choices=('kvm', 'hvf', 'tcg'))
    parser.add_argument('--qemu', help='defaults to the QEMU binary for --arch')
    os.umask(0o077)
    cycle(parser.parse_args())
