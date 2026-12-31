#!/usr/bin/env python3
"""Offline Linux/Keruba ext4 interoperability boots; artifacts go to a new --out directory."""
import argparse
import hashlib
from pathlib import Path
import runpy
import shutil
import stat
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import guest_profile

REF = runpy.run_path(str(ROOT / 'compat/run-busybox-reference.py'))
LINUX = Path('~/keruba-oracle/6.12.121/out/Image').expanduser()
LONG = 'x' * 100
BIG = bytes((i * 13 + 7) % 256 for i in range(20000))
CHUNK = b'keruba-sparse-end\n'
SPARSE = b'\0' * 8192 + CHUNK

PRELUDE = r'''#!/bin/sh
PATH=/bin
export PATH
set -ex
umask 022
trap 'echo INTEROP-FAIL; /bin/busybox poweroff -f; exit 1' EXIT
mount -t proc proc /proc
if [ -e /proc/devices ]; then cat /proc/devices; fi
mount -n -t ext4 /dev/vda /mnt
[ "$(/mnt/bin/busybox echo disk-exec-ok)" = disk-exec-ok ]
[ "$(cat /mnt/hello)" = KERUBA-EXT4-RW ]
'''
BASE_VERIFY = r'''
[ -d /mnt/interop/nested/inner ]
[ "$(ls -A /mnt/interop/nested | sort)" = "$(printf 'big\ninner\n')" ]
[ -z "$(ls -A /mnt/interop/nested/inner)" ]
[ "$(stat -c %a /mnt/interop/nested)" = 755 ]
[ "$(stat -c %a /mnt/interop/nested/inner)" = 755 ]
[ "$(stat -c %a /mnt/interop/sparse)" = 644 ]
[ "$(stat -c %a /mnt/interop/truncated)" = 644 ]
[ "$(stat -c %b /mnt/interop/sparse)" = 8 ]
cmp /big /mnt/interop/nested/big
cmp /sparse /mnt/interop/sparse
cmp /truncated /mnt/interop/truncated
[ "$(stat -c %a /mnt/interop/nested/big)" = 640 ]
[ "$(stat -c %h /mnt/interop/nested/big)" = 2 ]
[ "$(stat -c %i /mnt/interop/nested/big)" = "$(stat -c %i /mnt/interop/hard)" ]
[ "$(readlink /mnt/interop/short)" = nested/big ]
[ "$(readlink /mnt/interop/long)" = "$LONG" ]
[ ! -e /mnt/interop/unlinked ]
[ ! -e /mnt/interop/old ]
'''.replace('$LONG', LONG)
CREATE = r'''
mkdir -p /mnt/interop/nested/inner
cp /big /mnt/interop/old
chmod 640 /mnt/interop/old
mv /mnt/interop/old /mnt/interop/nested/big
ln /mnt/interop/nested/big /mnt/interop/hard
ln -s nested/big /mnt/interop/short
ln -s "$LONG" /mnt/interop/long
printf 'open-unlink-data\n' > /mnt/interop/unlinked
exec 3</mnt/interop/unlinked
rm /mnt/interop/unlinked
read -r line <&3
[ "$line" = open-unlink-data ]
exec 3<&-
dd if=/chunk of=/mnt/interop/sparse bs=4096 seek=2 conv=notrunc
cp /big /mnt/interop/truncated
truncate -s 10000 /mnt/interop/truncated
sync /mnt/interop/nested/big
'''.replace('$LONG', LONG)
K_CREATE = CREATE.replace('/mnt/interop', '/mnt/k-tree')
K_VERIFY = BASE_VERIFY.replace('/mnt/interop', '/mnt/k-tree')
K_NAMES = "ls -A /mnt/k-tree | sort | cmp /names-0 -\n"
PHASES = [
    CREATE + BASE_VERIFY + "ls -A /mnt/interop | sort | cmp /names-0 -\n",
    BASE_VERIFY + "ls -A /mnt/interop | sort | cmp /names-0 -\n"
    + K_CREATE + K_VERIFY + K_NAMES
    + "printf 'keruba-write\\n' > /mnt/interop/k-made\nsync /mnt/interop/k-made\n",
    BASE_VERIFY + K_VERIFY + K_NAMES
    + "ls -A /mnt/interop | sort | cmp /names-1 -\ncmp /k-expected /mnt/interop/k-made\n"
    + '[ "$(stat -c %a /mnt/interop/k-made)" = 644 ]\n'
    + "printf 'linux-again\\n' > /mnt/interop/l-made\nsync /mnt/interop/l-made\n",
    BASE_VERIFY + K_VERIFY + K_NAMES
    + "ls -A /mnt/interop | sort | cmp /names-2 -\ncmp /k-expected /mnt/interop/k-made\ncmp /l-expected /mnt/interop/l-made\n"
    + '[ "$(stat -c %a /mnt/interop/k-made)" = 644 ]\n[ "$(stat -c %a /mnt/interop/l-made)" = 644 ]\n',
]
END = r'''
sync
umount /mnt
umount /proc
trap - EXIT
echo INTEROP-PASS
/bin/busybox poweroff -f
exit 1
'''


def archive(phase, driver):
    E = REF['Entry']
    busybox = driver.busybox.read_bytes()
    if hashlib.sha256(busybox).hexdigest() != driver.busybox_sha:
        raise ValueError('unexpected BusyBox digest')
    entries = [E('bin', stat.S_IFDIR | 0o755), E('dev', stat.S_IFDIR | 0o755),
               E('proc', stat.S_IFDIR | 0o755), E('mnt', stat.S_IFDIR | 0o755),
               E('dev/console', stat.S_IFCHR | 0o600, major=5, minor=1),
               E('dev/null', stat.S_IFCHR | 0o666, major=1, minor=3),
               E('dev/vda', stat.S_IFBLK | 0o600, major=254, minor=0),
               E('bin/busybox', stat.S_IFREG | 0o755, busybox),
               E('init', stat.S_IFREG | 0o755, (PRELUDE + PHASES[phase] + END).encode())]
    applets = 'sh mount umount cat cmp mkdir cp chmod mv ln rm dd truncate sync stat readlink ls sort'.split()
    entries.extend(E('bin/' + name, stat.S_IFLNK | 0o777, b'busybox') for name in applets)
    names = ['hard', 'long', 'nested', 'short', 'sparse', 'truncated']
    files = {'big': BIG, 'chunk': CHUNK, 'sparse': SPARSE, 'truncated': BIG[:10000],
             'k-expected': b'keruba-write\n', 'l-expected': b'linux-again\n',
             'names-0': ''.join(x + '\n' for x in sorted(names)).encode(),
             'names-1': ''.join(x + '\n' for x in sorted(names + ['k-made'])).encode(),
             'names-2': ''.join(x + '\n' for x in sorted(names + ['k-made', 'l-made'])).encode()}
    entries.extend(E(name, stat.S_IFREG | 0o644, data) for name, data in files.items())
    return REF['pack_newc'](entries)


def check_serial(raw, status):
    if error := guest_profile.disk_shutdown_error(raw):
        raise RuntimeError(error)
    lines = raw.replace(b'\r', b'').splitlines()
    if (status or lines.count(b'INTEROP-PASS') != 1 or b'INTEROP-FAIL' in lines
            or not any(b'Power down' in line or b'Keruba power down' in line for line in lines)
            or any(bad in raw for bad in (b'Kernel panic', b'Oops:', b'BUG:'))):
        raise RuntimeError(f'guest failed (QEMU {status})')


def run(args):
    driver = guest_profile.Profile(args)
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu = shutil.which(args.qemu)
    if not qemu:
        raise RuntimeError('QEMU executable not found')
    disk = out / 'disk.img'
    print('creating fixture', flush=True)
    driver.create(disk, modern=args.modern, journal=args.journal, inodes=args.inodes)
    kernels = [args.linux_image, args.kernel or args.linux_image, args.linux_image,
               args.kernel or args.linux_image]
    for phase, kernel in enumerate(kernels):
        cpio = out / f'phase-{phase}.cpio'
        cpio.write_bytes(archive(phase, driver))
        command = driver.command(qemu, kernel.expanduser().resolve(strict=True), cpio, disk, cpus=args.cpus)
        (out / f'phase-{phase}.command.txt').write_text('\n'.join(map(str, command)) + '\n')
        print(f'boot {phase}: {kernel}', flush=True)
        try:
            completed = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                       stderr=subprocess.PIPE, timeout=args.timeout)
        except subprocess.TimeoutExpired as exc:
            (out / f'phase-{phase}.serial.log').write_bytes(exc.stdout or b'')
            (out / f'phase-{phase}.stderr.log').write_bytes(exc.stderr or b'')
            raise RuntimeError(f'phase {phase} timed out') from exc
        (out / f'phase-{phase}.serial.log').write_bytes(completed.stdout)
        (out / f'phase-{phase}.stderr.log').write_bytes(completed.stderr)
        try:
            check_serial(completed.stdout, completed.returncode)
        except RuntimeError as error:
            raise RuntimeError(f'phase {phase}: {error}; see logs in {out}') from error
        report = driver.check(disk)
        (out / f'phase-{phase}.e2fsck.log').write_text(report)
        print(f'phase {phase}: clean', flush=True)
    print(f'interoperability passed: {out}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--modern', action='store_true', help='use modern ext4 feature defaults')
    parser.add_argument('--journal', action='store_true', help='use modern features with an internal journal')
    parser.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    parser.add_argument('--out', type=Path, required=True, help='new disposable output directory')
    parser.add_argument('--linux-image', type=Path, default=LINUX)
    parser.add_argument('--kernel', type=Path, help='Keruba Image (required for paired mode)')
    parser.add_argument('--linux-only', action='store_true')
    parser.add_argument('--cpus', type=int, choices=(1, 2, 3, 4), default=1)
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--timeout', type=int, default=120)
    args = guest_profile.parse_args(parser)
    if args.inodes == 4096 and not (args.modern or args.journal):
        parser.error('--inodes 4096 requires --modern or --journal')
    if not args.linux_only and not args.kernel:
        parser.error('--kernel is required unless --linux-only is specified')
    if args.linux_only and args.kernel:
        parser.error('--kernel cannot be combined with --linux-only')
    try:
        run(args)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as exc:
        print(f'interop: {exc}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
