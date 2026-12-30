#!/usr/bin/env python3
"""Exercise disk-backed file data under cache pressure across guest boots."""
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
import test_root

LINUX = Path('~/keruba-oracle/6.12.121/out/Image').expanduser()

# Four 4-copy files contain over 20 MiB, larger than the former eager cache.
# Each file stays below 6 MiB. The checks use the pinned BusyBox itself as an
# independent byte-for-byte source instead of trusting hashes computed in a guest.
FOUR = 'four() { cat /bin/busybox /bin/busybox /bin/busybox /bin/busybox; }'
VERIFY = [
    FOUR,
    '(four; printf K) | cmp - /root/cache/a',
    'four | cmp - /root/cache/renamed',
    'four | cmp - /root/cache/c',
    'cmp /root/cache/c /root/cache/c-link',
    'for f in e f g h; do four | cmp - /root/cache/$f; done',
    'cat /bin/busybox /bin/busybox | cmp - /root/cache/d',
    '[ "$(stat -c %a /root/cache/c)" = 640 ]',
    '[ "$(stat -c %h /root/cache/c)" = 2 ]',
    '[ "$(stat -c %i /root/cache/c)" = "$(stat -c %i /root/cache/c-link)" ]',
    '[ ! -e /root/cache/b ]',
    '[ "$(/root/cache/run)" = cache-script-ok ]',
]
# The last phase expects the second guest's append as well.
VERIFY_FINAL = [s.replace('(four; printf K)', '(four; printf KL)') for s in VERIFY]


def stages(n):
    return [
        ['mkdir /root/cache',
         'for f in a b c d; do cat /bin/busybox /bin/busybox /bin/busybox /bin/busybox > /root/cache/$f; done',
         "printf '#!/bin/sh\\necho cache-script-ok\\n' > /root/cache/run",
         'chmod 755 /root/cache/run', 'sync'],
        # Touch c's metadata and b's directory entry first, before opening the
        # large files in this fresh guest. Rename b without reading its data.
        ['chmod 640 /root/cache/c', 'ln /root/cache/c /root/cache/c-link',
         'mv /root/cache/b /root/cache/renamed',
         '[ "$(/root/cache/run)" = cache-script-ok ]',
         FOUR,
         'for f in a renamed c d d c renamed a; do echo read-$f; four | cmp - /root/cache/$f; done',
         "printf K >> /root/cache/a", f'truncate -s {2 * n} /root/cache/d',
         # No explicit sync between files. The kernel must make room for
         # new writes by persisting and evicting closed dirty file data.
         'for f in e f g h; do echo write-$f; four > /root/cache/$f; done',
         'sync'] + VERIFY[1:],
        VERIFY + ["printf L >> /root/cache/a", 'sync', VERIFY_FINAL[1]],
        VERIFY_FINAL,
    ]


def run(args):
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu = shutil.which(args.qemu)
    if not qemu:
        raise ValueError('QEMU executable not found')
    linux = args.linux_image.expanduser().resolve(strict=True)
    other = linux if args.linux_only else args.kernel.expanduser().resolve(strict=True)
    n = fixture.BUSYBOX.stat().st_size
    if not (4 * n + 2 <= 6 * 1024 * 1024 and 16 * n > 20 * 1024 * 1024):
        raise ValueError('pinned BusyBox size does not meet cache workload bounds')
    driver = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
    disk = out / 'root.img'
    print('creating 64 MiB bootable journaled fixture', flush=True)
    initial = fixture.create(disk, size_mib=64, inodes=args.inodes, boot=True, journal=True)
    (out / 'initial.sha256').write_text(initial + '\n')
    phase_steps = stages(n)
    for index, kernel in enumerate((linux, other, linux, other)):
        readonly = index == 3
        before = test_root.digest(disk)
        command = driver['fixture_command'](qemu, kernel, None, disk, cpus=args.cpus,
                                         root=True, readonly=readonly)
        if '-initrd' in command:
            raise RuntimeError('direct-root boot unexpectedly includes an initrd')
        (out / f'boot-{index}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
        steps = list(phase_steps[index])
        if kernel == linux and not readonly:
            steps += ['sync', 'mount -n -t ext4 -o remount,ro /dev/vda /']
        # test_root sends one command to the pinned BusyBox interactive
        # shell, which has CONFIG_FEATURE_EDITING_MAX_LEN=1024.
        script = 'set -e; ' + '; '.join(steps) + '; echo ROOT-TEST-PASS'
        if len(('/bin/sh -c ' + shlex.quote(script)).encode()) >= 1000:
            raise RuntimeError('guest command exceeds safe terminal line length')
        print(f'boot {index}: {kernel}' + (' (read-only)' if readonly else ''), flush=True)
        test_root.boot(command, steps, out / f'boot-{index}.serial.log',
                       out / f'boot-{index}.stderr.log', args.timeout)
        after = test_root.digest(disk)
        (out / f'boot-{index}.sha256').write_text(after + '\n')
        if readonly and after != before:
            raise RuntimeError('read-only guest changed the image')
        try:
            report = fixture.check(disk)
        except RuntimeError as error:
            (out / f'boot-{index}.e2fsck.log').write_text(str(error) + '\n')
            raise
        (out / f'boot-{index}.e2fsck.log').write_text(report)
        print(f'boot {index}: passed, e2fsck clean', flush=True)
    print(f'cache interoperability passed: {out}')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--out', required=True, type=Path, help='new disposable local output directory')
    p.add_argument('--kernel', type=Path, help='Keruba disk-enabled Image')
    p.add_argument('--linux-only', action='store_true')
    p.add_argument('--linux-image', type=Path, default=LINUX)
    p.add_argument('--qemu', default='qemu-system-aarch64')
    p.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    p.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    p.add_argument('--timeout', type=int, default=600, help='seconds per boot')
    args = p.parse_args()
    if args.linux_only == bool(args.kernel):
        p.error('choose exactly one of --linux-only or --kernel')
    if args.timeout <= 0:
        p.error('--timeout must be positive')
    try:
        run(args)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(f'cache interop: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
