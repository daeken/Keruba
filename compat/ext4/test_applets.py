#!/usr/bin/env python3
"""Verify a complete BusyBox applet installation across direct-root guests."""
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

# These checks read names as lines, preserving '[' and '[[' literally. The
# applet list comes from the pinned BusyBox itself, then remains on the image.
VERIFY_LIST = [
    '/bin/busybox --list | sort | cmp - /root/applet-names',
    '[ "$(wc -l < /root/applet-names)" -eq 402 ]',
]
VERIFY_LINKS = [
    'ls -1A "$d" | sort | cmp - "$names"',
    'target=/bin/busybox',
    'while IFS= read -r name; do [ -L "$d/$name" ] && [ "$(readlink "$d/$name")" = "$target" ] || exit 91; done < "$names"',
]
STAGES = [
    [
        '/bin/busybox --list | sort > /root/applet-names',
        '[ "$(wc -l < /root/applet-names)" -eq 402 ]',
        'mkdir /root/applets', '/bin/busybox --install -s /root/applets',
        'ls -1A /root/applets | sort | cmp - /root/applet-names',
        '[ "$(/root/applets/echo install-ok)" = install-ok ]',
        'sync',
    ],
    ['d=/root/applets', 'names=/root/applet-names'] + VERIFY_LIST + VERIFY_LINKS + [
        '"$d/echo" linux-applet-marker > /root/applet-marker',
        '"$d/mv" "$d" /root/applets-renamed',
        '[ ! -e /root/applets ]', 'sync',
    ],
    ['d=/root/applets-renamed'] + VERIFY_LIST + [
        'ls -1A "$d" | sort | cmp - /root/applet-names',
        '[ "$("$d/cat" /root/applet-marker)" = linux-applet-marker ]',
        '[ -L "$d/[" ]', '[ -L "$d/[[" ]',
        '[ ! -e "$d/zz-test-one" ]', '[ ! -L "$d/zz-test-one" ]',
        '[ ! -e "$d/zz-test-two" ]', '[ ! -L "$d/zz-test-two" ]',
        '"$d/mv" "$d/[" "$d/zz-test-one"',
        '"$d/mv" "$d/[[" "$d/zz-test-two"',
        'while IFS= read -r name; do case "$name" in "[") name=zz-test-one;; "[[") name=zz-test-two;; esac; printf "%s\\n" "$name"; done < /root/applet-names | sort > /root/applet-names-final',
        '"$d/echo" keruba-applet-marker > /root/applet-marker-keruba',
        'sync',
    ],
    ['d=/root/applets-renamed', 'names=/root/applet-names-final'] + VERIFY_LIST + VERIFY_LINKS + [
        '[ "$(wc -l < /root/applet-names-final)" -eq 402 ]',
        '[ ! -e /root/applets ]', '[ ! -L /root/applets ]',
        '[ ! -L "$d/[" ]', '[ ! -L "$d/[[" ]',
        '[ -L "$d/zz-test-one" ]', '[ -L "$d/zz-test-two" ]',
        '[ "$("$d/cat" /root/applet-marker)" = linux-applet-marker ]',
        '[ "$("$d/cat" /root/applet-marker-keruba)" = keruba-applet-marker ]',
    ],
]


def steps_for(index, linux):
    steps = [*STAGES[index], 'echo applets-ok-402']
    if linux and index != 3:
        steps += ['sync', 'mount -n -t ext4 -o remount,ro /dev/vda /']
    return steps


def run(args):
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu = shutil.which(args.qemu)
    if not qemu:
        raise ValueError('QEMU executable not found')
    linux = args.linux_image.expanduser().resolve(strict=True)
    other = linux if args.linux_only else args.kernel.expanduser().resolve(strict=True)
    driver = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
    disk = out / 'applets.img'
    print(f'creating journaled {args.inodes}-inode direct-root fixture', flush=True)
    initial = fixture.create(disk, boot=True, journal=True, inodes=args.inodes)
    (out / 'initial.sha256').write_text(initial + '\n')
    for index, kernel in enumerate((other, linux, other, linux)):
        readonly = index == 3
        before = test_root.digest(disk)
        command = driver['fixture_command'](qemu, kernel, None, disk, cpus=args.cpus,
                                            root=True, readonly=readonly)
        if '-initrd' in command:
            raise RuntimeError('direct-root boot unexpectedly includes an initrd')
        (out / f'boot-{index}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
        steps = steps_for(index, kernel == linux)
        inputs = test_root.shell_input(steps)
        if len(inputs) >= 3500:
            raise RuntimeError('guest command exceeds terminal line limit')
        (out / f'boot-{index}.guest.txt').write_bytes(inputs)
        serial, stderr = out / f'boot-{index}.serial.log', out / f'boot-{index}.stderr.log'
        report = out / f'boot-{index}.e2fsck.log'
        print(f'boot {index}: {kernel}' + (' (read-only)' if readonly else ''), flush=True)
        failure = None
        try:
            test_root.boot(command, steps, serial, stderr, args.timeout)
            if serial.read_bytes().splitlines().count(b'applets-ok-402') != 1:
                raise RuntimeError('missing applet completion marker')
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            failure = str(error)
        try:
            report.write_text(fixture.check(disk))
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            report.write_text(str(error) + '\n')
            failure = (failure + '; ' if failure else '') + f'offline check failed: {report}'
        after = test_root.digest(disk)
        (out / f'boot-{index}.sha256').write_text(after + '\n')
        if readonly and after != before:
            failure = (failure + '; ' if failure else '') + 'read-only guest changed the image'
        if failure:
            raise RuntimeError(f'boot {index}: {failure}')
        print(f'boot {index}: passed, e2fsck clean', flush=True)
    print(f'applet interoperability passed: {out}')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--out', required=True, type=Path, help='new disposable local output directory')
    p.add_argument('--kernel', type=Path, help='Keruba disk-enabled Image')
    p.add_argument('--linux-only', action='store_true')
    p.add_argument('--inodes', type=int, choices=(512, 4096), default=4096)
    p.add_argument('--linux-image', type=Path, default=test_root.LINUX)
    p.add_argument('--qemu', default='qemu-system-aarch64')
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
        print(f'applet interop: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
