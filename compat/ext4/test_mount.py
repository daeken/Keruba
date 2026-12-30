#!/usr/bin/env python3
"""Compare ext4 mount lifetime behavior on disposable Linux and Keruba guests."""
import argparse
import hashlib
from pathlib import Path
import runpy
import shlex
import stat
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixture
import test_root

ORACLE = Path('~/keruba-oracle').expanduser().resolve()
LINUX = ORACLE / '6.12.121/out/Image'
KERNEL = ROOT / 'target/linux/image,disk/Image'
MOUNT_RO = 'mount -n -t ext4 -o ro /dev/vda /mnt'
MOUNT_RW = 'mount -n -t ext4 /dev/vda /mnt'

RO = [
    MOUNT_RO,
    "printf 'KERUBA-EXT4-RW\\n' | cmp - /mnt/hello",
    '[ "$(/mnt/bin/busybox echo disk-exec)" = disk-exec ]',
    'if (printf forbidden > /mnt/ro-write) 2>/dev/null; then exit 41; fi',
    '[ ! -e /mnt/ro-write ]',
    'umount /mnt',
]
VERIFY = [
    "printf 'moved-data\\n' | cmp - /mnt/b/moved/value",
    '[ ! -e /mnt/a/from ]', '[ -d /mnt/b/moved ]',
    '[ "$(stat -c %a /mnt/b/moved/value)" = 640 ]',
    '[ "$(stat -c %h /mnt/b/moved/value)" = 2 ]',
    '[ "$(stat -c %i /mnt/b/moved/value)" = "$(stat -c %i /mnt/hard)" ]',
    '[ "$(readlink /mnt/short)" = b/moved/value ]',
    "printf 'new-content\\n' | cmp - /mnt/replaced",
    '[ "$(stat -c %s /mnt/sparse)" = 12288 ]',
    '[ "$(stat -c %b /mnt/sparse)" = 8 ]',
    'dd if=/dev/zero bs=4096 count=3 2>/dev/null | cmp - /mnt/sparse',
]
LIFECYCLE = [
    MOUNT_RW,
    'exec 3</mnt/hello',
    'if umount /mnt 2>/tmp/fd-error; then exit 42; fi',
    'cat /tmp/fd-error',
    "printf 'KERUBA-EXT4-RW\\n' | cmp - /mnt/hello",
    'exec 3<&-',
    '(cd /mnt; if umount /mnt 2>/tmp/cwd-error; then exit 43; fi)',
    'cat /tmp/cwd-error',
    "printf 'KERUBA-EXT4-RW\\n' | cmp - /mnt/hello",
    'if ln /bin/busybox /mnt/exdev-link 2>/tmp/exdev-error; then exit 44; fi',
    'cat /tmp/exdev-error',
    'grep -iq "cross-device link" /tmp/exdev-error',
    '[ ! -e /mnt/exdev-link ]',
    'mkdir -p /mnt/a/from /mnt/b',
    "printf 'moved-data\\n' > /mnt/a/from/value",
    'chmod 640 /mnt/a/from/value', 'mv /mnt/a/from /mnt/b/moved',
    'ln /mnt/b/moved/value /mnt/hard', 'ln -s b/moved/value /mnt/short',
    "printf 'old-content\\n' > /mnt/replaced", 'exec 3</mnt/replaced',
    "printf 'new-content\\n' > /mnt/replacement", 'mv -f /mnt/replacement /mnt/replaced',
    "printf 'old-content\\n' > /tmp/old-expected",
    'cat <&3 | cmp - /tmp/old-expected', 'exec 3<&-',
    'dd if=/dev/zero of=/mnt/sparse bs=4096 count=1 seek=2 2>/dev/null',
    'sync',
] + VERIFY + ['umount /mnt', MOUNT_RW] + VERIFY + ['umount /mnt']
REBOOT_VERIFY = [MOUNT_RW] + VERIFY + ['umount /mnt']


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as handle:
        for part in iter(lambda: handle.read(1024 * 1024), b''):
            h.update(part)
    return h.hexdigest()


def run(args):
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu = shutil.which(args.qemu)
    if not qemu:
        raise ValueError('QEMU executable not found')
    driver = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
    linux = args.linux_image.expanduser().resolve(strict=True) if args.guest != 'keruba' else None
    keruba = args.kernel.expanduser().resolve(strict=True) if args.guest != 'linux' else None
    busybox = fixture.BUSYBOX.read_bytes()
    shell = driver['SHELL']
    ref = driver['REF']
    def make_archive(path, commands):
        entry = ref.Entry
        entries = shell['archive_entries'](busybox)
        entries.extend([entry('mnt', stat.S_IFDIR | 0o755),
                        entry('dev/vda', stat.S_IFBLK | 0o600, major=254, minor=0)])
        entries.extend(entry('bin/' + name, stat.S_IFLNK | 0o777, b'busybox')
                       for name in ('mount', 'umount', 'df'))
        script = ('#!/bin/sh\nset -ex\n' + '\n'.join(commands) + '\n').encode()
        entries.append(entry('mount-test', stat.S_IFREG | 0o755, script))
        path.write_bytes(ref.pack_newc(entries))
    original = out / 'original.img'
    print('creating fresh fixture', flush=True)
    initial = fixture.create(original, modern=args.modern, journal=args.journal, inodes=args.inodes)
    (out / 'initial.sha256').write_text(initial + '\n')
    failures = []
    guests = (('linux', linux), ('keruba', keruba))
    for name, kernel in guests:
        if args.guest != 'all' and args.guest != name:
            continue
        for cpus in args.cpus:
            for case, steps, readonly in (('ro-rw-drive', RO, False),
                                          ('ro-ro-drive', RO, True),
                                          ('lifecycle', LIFECYCLE, False)):
                label = f'{name}-{cpus}-{case}'
                image = out / f'{label}.img'
                with original.open('rb') as source, image.open('xb') as dest:
                    shutil.copyfileobj(source, dest)
                stages = [('initial', steps)]
                if case == 'lifecycle':
                    stages.append(('reboot', REBOOT_VERIFY))
                for stage, commands in stages:
                    sublabel = f'{label}-{stage}'
                    initrd = out / f'{sublabel}.cpio'
                    make_archive(initrd, commands)
                    command = driver['fixture_command'](qemu, kernel, initrd, image, cpus=cpus,
                                                     readonly=readonly, root=False)
                    (out / f'{sublabel}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
                    before = digest(image)
                    print(f'{sublabel}: boot', flush=True)
                    error = None
                    try:
                        test_root.boot(command, ['/bin/sh /mount-test'], out / f'{sublabel}.serial.log',
                                       out / f'{sublabel}.stderr.log', args.timeout)
                        if case.startswith('ro-') and digest(image) != before:
                            raise RuntimeError('read-only mount changed image bytes')
                    except (OSError, RuntimeError, subprocess.SubprocessError) as exc:
                        error = str(exc)
                    try:
                        report = fixture.check(image)
                        (out / f'{sublabel}.e2fsck.log').write_text(report)
                    except (OSError, RuntimeError, subprocess.SubprocessError) as exc:
                        error = (error + '; ' if error else '') + f'e2fsck: {exc}'
                    (out / f'{sublabel}.sha256').write_text(digest(image) + '\n')
                    if error:
                        failures.append((sublabel, error))
                        print(f'{sublabel}: FAIL: {error}', flush=True)
                        break
                    print(f'{sublabel}: passed', flush=True)
    if failures:
        raise RuntimeError(f'{len(failures)} case(s) failed; see logs in {out}')
    print(f'mount lifecycle passed: {out}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--modern', action='store_true', help='use modern ext4 feature defaults')
    parser.add_argument('--journal', action='store_true', help='use modern features with an internal journal')
    parser.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--kernel', type=Path, default=KERNEL)
    parser.add_argument('--linux-image', type=Path, default=LINUX)
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--guest', choices=('all', 'linux', 'keruba'), default='all')
    parser.add_argument('--cpus', type=int, nargs='+', choices=range(1, 5), default=(1, 4))
    parser.add_argument('--timeout', type=int, default=45)
    args = parser.parse_args()
    if args.inodes == 4096 and not (args.modern or args.journal):
        parser.error('--inodes 4096 requires --modern or --journal')
    if args.timeout <= 0:
        parser.error('--timeout must be positive')
    try:
        run(args)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as exc:
        print(f'mount lifecycle: {exc}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
