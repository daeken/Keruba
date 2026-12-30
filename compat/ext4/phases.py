# SPDX-License-Identifier: MIT
"""Run one file operation probe on Linux, Keruba, Linux and read-only Keruba."""
import argparse
from pathlib import Path
import runpy
import shlex
import shutil
import subprocess
import sys

import fixture
import probe as guest
import test_root

ROOT = Path(__file__).resolve().parents[2]


def archive(path, driver, probe, phase, name, checks=None):
    options = '-o ro ' if phase == 3 else ''
    script = f'''#!/bin/sh
set -ex
mount -n -t ext4 {options}/dev/vda /mnt
trap 'umount /mnt || true' EXIT
/{name}-probe {phase}
'''
    if checks:
        script += checks(phase)
    if phase != 3:
        script += 'sync\n'
    script += 'umount /mnt\ntrap - EXIT\n'
    guest.archive(path, driver, probe, f'{name}-probe', script, f'{name}-test')


def run(args, name, source, checks):
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu, clang = shutil.which(args.qemu), shutil.which(args.clang)
    if not qemu or not clang:
        raise ValueError('QEMU and Clang executables are required')
    linux = args.linux_image.expanduser().resolve(strict=True)
    other = linux if args.linux_only else args.kernel.expanduser().resolve(strict=True)
    driver = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
    probe = guest.build(out, clang, driver['REF'], Path(__file__).with_name(source))
    disk = out / f'{name}.img'
    print(f'creating disposable {name} fixture', flush=True)
    (out / 'initial.sha256').write_text(fixture.create(
        disk, inodes=args.inodes, modern=args.modern, journal=args.journal) + '\n')
    for phase, kernel in enumerate((linux, other, linux, other)):
        readonly = phase == 3
        before = test_root.digest(disk)
        initrd = out / f'phase-{phase}.cpio'
        archive(initrd, driver, probe, phase, name, checks)
        command = driver['fixture_command'](qemu, kernel, initrd, disk, cpus=args.cpus,
                                            readonly=readonly, root=False)
        (out / f'phase-{phase}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
        serial, stderr = out / f'phase-{phase}.serial.log', out / f'phase-{phase}.stderr.log'
        report = out / f'phase-{phase}.e2fsck.log'
        print(f'phase {phase}: boot' + (' (read-only)' if readonly else ''), flush=True)
        failure = None
        try:
            test_root.boot(command, [f'/bin/sh /{name}-test'], serial, stderr, args.timeout)
            lines = serial.read_bytes().replace(b'\r', b'').splitlines()
            if lines.count(f'{name}-ok'.encode()) != 1:
                raise RuntimeError(f'guest probe marker missing or repeated: {serial}')
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            failure = str(error)
        try:
            report.write_text(fixture.check(disk))
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            report.write_text(str(error) + '\n')
            failure = (failure + '; ' if failure else '') + f'offline check failed: {report}'
        after = test_root.digest(disk)
        (out / f'phase-{phase}.sha256').write_text(after + '\n')
        if readonly and after != before:
            failure = (failure + '; ' if failure else '') + 'read-only guest changed the image'
        if failure:
            raise RuntimeError(f'phase {phase}: {failure}')
        print(f'phase {phase}: passed, e2fsck clean', flush=True)
    print(f'{name} interoperability passed: {out}')


def main(description, name, source, *, modern_only=False, checks=None):
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument('--out', type=Path, required=True, help='new disposable local output directory')
    parser.add_argument('--kernel', type=Path, help='Keruba Image with disk support')
    parser.add_argument('--linux-only', action='store_true')
    parser.add_argument('--linux-image', type=Path, default=test_root.LINUX)
    profiles = parser.add_mutually_exclusive_group()
    if not modern_only:
        profiles.add_argument('--classic', action='store_true', help='classic ext4 (default)')
    profiles.add_argument('--modern', action='store_true', help='modern ext4 without a journal')
    profiles.add_argument('--journal', action='store_true',
                          help='modern ext4 with an internal journal' + (' (default)' if modern_only else ''))
    parser.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=4096 if modern_only else 256)
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--clang', default='clang')
    parser.add_argument('--timeout', type=int, default=120)
    args = parser.parse_args()
    if args.linux_only == bool(args.kernel):
        parser.error('choose exactly one of --linux-only or --kernel')
    if modern_only:
        args.journal = not args.modern
    if args.inodes == 4096 and not (args.modern or args.journal):
        parser.error('--inodes 4096 requires --modern or --journal')
    if args.timeout <= 0:
        parser.error('--timeout must be positive')
    try:
        run(args, name, source, checks)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        print(f'{name} interop: {error}', file=sys.stderr)
        return 1
    return 0
