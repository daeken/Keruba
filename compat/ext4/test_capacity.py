#!/usr/bin/env python3
"""Fill a disposable ext4 disk in Keruba and verify it from Linux."""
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
SOURCE = ROOT / 'compat/ext4/capacity_guest.c'


def archive(path, driver, probe, phase):
    options = '-o ro ' if phase else ''
    script = f'''#!/bin/sh
set -ex
mount -n -t ext4 {options}/dev/vda /mnt
trap 'umount /mnt || true' EXIT
/capacity-probe {phase}
umount /mnt
trap - EXIT
'''
    guest.archive(path, driver, probe, 'capacity-probe', script, 'capacity-test')


def observed_counts(serial):
    lines = serial.read_bytes().replace(b'\r', b'').splitlines()
    rows = [line.split()[1:] for line in lines if line.startswith(b'capacity-bytes ')]
    if (lines.count(b'capacity-ok') != 1 or len(rows) != 1 or len(rows[0]) != 4
            or not all(field.isdigit() for field in rows[0])):
        raise RuntimeError(f'expected one capacity result and success marker in {serial}')
    return tuple(map(int, rows[0]))


def run(args):
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu = shutil.which(args.qemu)
    clang = shutil.which(args.clang)
    if not qemu or not clang:
        raise ValueError('QEMU and Clang executables are required')
    keruba = args.kernel.expanduser().resolve(strict=True)
    linux = args.linux_image.expanduser().resolve(strict=True)
    driver = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
    probe = guest.build(out, clang, driver['REF'], SOURCE)
    disk = out / 'capacity.img'
    print('creating disposable capacity fixture', flush=True)
    (out / 'initial.sha256').write_text(fixture.create(
        disk, size_mib=16 if args.journal else 8, inodes=args.inodes, empty=True,
        modern=args.modern, journal=args.journal) + '\n')
    expected = None
    for phase, kernel in enumerate((keruba, linux)):
        readonly = phase == 1
        before = test_root.digest(disk)
        initrd = out / f'phase-{phase}.cpio'
        archive(initrd, driver, probe, phase)
        command = driver['fixture_command'](qemu, kernel, initrd, disk, cpus=args.cpus,
                                         readonly=readonly, root=False)
        (out / f'phase-{phase}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
        serial = out / f'phase-{phase}.serial.log'
        stderr = out / f'phase-{phase}.stderr.log'
        report = out / f'phase-{phase}.e2fsck.log'
        print(f'phase {phase}: boot' + (' (Linux, read-only)' if readonly else ' (Keruba)'), flush=True)
        failures = []
        try:
            test_root.boot(command, ['/bin/sh /capacity-test'], serial, stderr, args.timeout)
            counts = observed_counts(serial)
            if readonly and counts != expected:
                raise RuntimeError(f'Linux counts {counts} differ from Keruba counts {expected}')
            expected = counts
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            failures.append(str(error))
        try:
            report.write_text(fixture.check(disk))
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            report.write_text(str(error) + '\n')
            failures.append(f'offline check failed: {report}')
        after = test_root.digest(disk)
        (out / f'phase-{phase}.sha256').write_text(after + '\n')
        if readonly and after != before:
            failures.append('read-only Linux verification changed the image')
        if not readonly and after == before:
            failures.append('Keruba left the fixture unchanged')
        if failures:
            raise RuntimeError(f'phase {phase}: {", ".join(failures)}')
        print(f'phase {phase}: passed, e2fsck clean', flush=True)
    print(f'capacity interoperability passed: {out}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True, help='new disposable local output directory')
    parser.add_argument('--kernel', type=Path, required=True, help='Keruba Image with ext4 support')
    parser.add_argument('--linux-image', type=Path, default=test_root.LINUX)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument('--classic', action='store_true', help='classic ext4 (default)')
    modes.add_argument('--modern', action='store_true', help='modern ext4 without a journal')
    modes.add_argument('--journal', action='store_true', help='modern ext4 with an internal journal')
    parser.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--clang', default='clang')
    parser.add_argument('--timeout', type=int, default=120)
    args = parser.parse_args()
    if args.inodes == 4096 and not (args.modern or args.journal):
        parser.error('--inodes 4096 requires --modern or --journal')
    if args.timeout <= 0:
        parser.error('--timeout must be positive')
    try:
        run(args)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        print(f'capacity interop: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
