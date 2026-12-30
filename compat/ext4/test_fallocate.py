#!/usr/bin/env python3
"""Compare file preallocation and space management across Linux and Keruba."""
import argparse
from pathlib import Path
import runpy
import shlex
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixture
import probe as guest
import test_root

SOURCE = ROOT / 'compat/ext4/fallocate.c'
LINUX = test_root.LINUX


def archive(path, driver, probe, phase):
    options = '-o ro ' if phase == 3 else ''
    script = f'''#!/bin/sh
set -ex
mount -n -t ext4 {options}/dev/vda /mnt
trap 'umount /mnt || true' EXIT
/fallocate-probe {phase}
'''
    if phase != 3:
        script += 'sync\n'
    script += 'umount /mnt\ntrap - EXIT\n'
    guest.archive(path, driver, probe, 'fallocate-probe', script, 'fallocate-test')


def run(args):
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu, clang = shutil.which(args.qemu), shutil.which(args.clang)
    if not qemu or not clang:
        raise ValueError('QEMU and Clang executables are required')
    linux = args.linux_image.expanduser().resolve(strict=True)
    other = linux if args.linux_only else args.kernel.expanduser().resolve(strict=True)
    driver = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
    probe = guest.build(out, clang, driver['REF'], SOURCE)
    disk = out / 'fallocate.img'
    print('creating disposable fallocate fixture', flush=True)
    (out / 'initial.sha256').write_text(fixture.create(
        disk, inodes=args.inodes, modern=args.modern, journal=args.journal) + '\n')
    for phase, kernel in enumerate((linux, other, linux, other)):
        readonly = phase == 3
        before = test_root.digest(disk)
        initrd = out / f'phase-{phase}.cpio'
        archive(initrd, driver, probe, phase)
        command = driver['fixture_command'](qemu, kernel, initrd, disk, cpus=args.cpus,
                                         readonly=readonly, root=False)
        (out / f'phase-{phase}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
        serial, stderr = out / f'phase-{phase}.serial.log', out / f'phase-{phase}.stderr.log'
        report = out / f'phase-{phase}.e2fsck.log'
        print(f'phase {phase}: boot' + (' (read-only)' if readonly else ''), flush=True)
        failure = None
        try:
            test_root.boot(command, ['/bin/sh /fallocate-test'], serial, stderr, args.timeout)
            lines = serial.read_bytes().replace(b'\r', b'').splitlines()
            if lines.count(b'fallocate-ok') != 1:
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
    print(f'fallocate interoperability passed: {out}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True, help='new disposable local output directory')
    parser.add_argument('--kernel', type=Path, help='Keruba Image with disk support')
    parser.add_argument('--linux-only', action='store_true')
    parser.add_argument('--linux-image', type=Path, default=LINUX)
    profiles = parser.add_mutually_exclusive_group()
    profiles.add_argument('--classic', action='store_true', help='classic ext4 (default)')
    profiles.add_argument('--modern', action='store_true', help='modern ext4 without a journal')
    profiles.add_argument('--journal', action='store_true', help='modern ext4 with an internal journal')
    parser.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--clang', default='clang')
    parser.add_argument('--timeout', type=int, default=120)
    args = parser.parse_args()
    if args.linux_only == bool(args.kernel):
        parser.error('choose exactly one of --linux-only or --kernel')
    if args.inodes == 4096 and not (args.modern or args.journal):
        parser.error('--inodes 4096 requires --modern or --journal')
    if args.timeout <= 0:
        parser.error('--timeout must be positive')
    try:
        run(args)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        print(f'fallocate interop: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
