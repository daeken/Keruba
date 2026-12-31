#!/usr/bin/env python3
"""Compare ext4 remounts on disposable Linux and Keruba guests."""
import argparse
from pathlib import Path
import shlex
import shutil
import subprocess
import sys

import guest_profile
import probe as guest_probe
import test_root


ROOT = Path(__file__).resolve().parents[2]
GUEST_SOURCE = r'''
#include "raw-call.h"

int guest_main(usize argc, char **argv) {
    if (argc != 4 && argc != 5)
        return 125;
    long expected;
    switch (argv[3][0]) {
    case 'o': expected = 0; break;
    case 'b': expected = -16; break;
    case 'd': expected = -13; break;
    case 'i': expected = -22; break;
    default: return 125;
    }
    long source = argc == 5 ? (long)"/nonexistent-remount-source" : 0;
    long type = argc == 5 ? (long)"ignored-remount-type" : 0;
    long result = call(40, source, (long)argv[1], type, 32 | (argv[2][1] == 'o'), 0, 0);
    if (result == expected)
        return 0;
    return result < 0 && result > -125 ? -result : 125;
}
'''


def current_mode(path, mode):
    return f'''awk '$2 == "{path}" && $3 == "ext4" && $4 ~ /^{mode}(,|$)/ {{ ok=1 }} END {{ exit !ok }}' /proc/mounts'''


NESTED = [
    'mount -n -t ext4 /dev/vda /mnt',
    current_mode('/mnt', 'rw'),
    '/remount-call /mnt/hello ro invalid',
    "printf 'prior\n' > /mnt/remount-file",
    'exec 3</mnt/remount-file',
    '(exec 9>/mnt/child-writer; touch /tmp/writer-ready; '
    'while [ ! -e /tmp/writer-done ]; do sleep 0.1; done) & writer=$!',
    'while [ ! -e /tmp/writer-ready ]; do sleep 0.1; done',
    '/remount-call /mnt ro busy',
    current_mode('/mnt', 'rw'),
    'touch /tmp/writer-done', 'wait "$writer"',
    "printf 'open but unlinked\n' > /mnt/detached-file",
    'exec 4</mnt/detached-file', 'rm /mnt/detached-file',
    '/remount-call /mnt ro busy', 'exec 4<&-',
    '/remount-call /mnt ro ok ignored',
    current_mode('/mnt', 'ro'),
    '/remount-call /mnt ro ok',
    'read -r value <&3', '[ "$value" = prior ]', 'exec 3<&-',
    'if (printf forbidden > /mnt/ro-write) 2>/dev/null; then exit 61; fi',
    '[ ! -e /mnt/ro-write ]',
    '/remount-call /mnt rw ok',
    current_mode('/mnt', 'rw'),
    "printf 'after\n' > /mnt/remount-file",
    'mount -n -o remount,ro /mnt',
    current_mode('/mnt', 'ro'),
    'umount /mnt',
    'mount -n -t ext4 -o ro /dev/vda /mnt',
    "printf 'after\n' | cmp - /mnt/remount-file",
    'umount /mnt',
]
READONLY_DRIVE = [
    'mount -n -t ext4 -o ro /dev/vda /mnt',
    '/remount-call /mnt rw denied',
    '/remount-call /mnt ro ok',
    current_mode('/mnt', 'ro'),
    "printf 'KERUBA-EXT4-RW\n' | cmp - /mnt/hello",
    'umount /mnt',
]
DIRECT_ROOT = [
    current_mode('/', 'rw'),
    "printf 'prior\n' > /root/remount-file",
    'mount -n -o remount,ro /',
    current_mode('/', 'ro'),
    'if (printf forbidden > /root/ro-write) 2>/dev/null; then exit 62; fi',
    '[ ! -e /root/ro-write ]',
    'mount -n -t ext4 -o remount,rw /dev/vda /',
    current_mode('/', 'rw'),
    "printf 'after\n' >> /root/remount-file",
    'mount -n -o remount,ro /',
    current_mode('/', 'ro'),
    "printf 'prior\nafter\n' | cmp - /root/remount-file",
]


def archive(path, driver, probe, steps):
    script = '#!/bin/sh\nset -ex\n' + '\n'.join(steps) + '\n'
    guest_probe.archive(path, driver, probe, 'remount-call', script, 'remount-test')


def run(args):
    driver = guest_profile.Profile(args)
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    if driver.x86:
        source = ROOT / 'compat/x86_64/ext4/remount-call.c'
    else:
        source = out / 'remount-call.c'
        source.write_text(GUEST_SOURCE)
    probe = guest_probe.build(out, args.clang, driver, source)
    mounted = out / 'remount-base.img'
    direct = out / 'remount-root.img'
    print('creating disposable ext4 fixtures', flush=True)
    format_options = dict(modern=args.modern, journal=args.journal, inodes=args.inodes)
    driver.create(mounted, **format_options)
    driver.create(direct, boot=True, **format_options)
    for guest, kernel in [('linux', args.linux_image), ('keruba', args.kernel)]:
        kernel = kernel.expanduser().resolve(strict=True)
        for cpus in args.cpus:
            for name, readonly, root, steps in [('nested', False, False, NESTED),
                                                 ('drive-ro', True, False, READONLY_DRIVE),
                                                 ('root', False, True, DIRECT_ROOT)]:
                label = f'{guest}-{cpus}-{name}'
                image = out / f'{label}.img'
                shutil.copyfile(direct if root else mounted, image)
                before = test_root.digest(image)
                initrd = None
                if not root:
                    initrd = out / f'{label}.cpio'
                    archive(initrd, driver, probe, steps)
                    steps = ['/bin/sh /remount-test']
                command = driver.command(args.qemu, kernel, initrd, image,
                                                 cpus=cpus, readonly=readonly, root=root)
                (out / f'{label}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
                print(f'{label}: boot', flush=True)
                test_root.boot(command, steps, out / f'{label}.serial.log',
                               out / f'{label}.stderr.log', args.timeout)
                if readonly and test_root.digest(image) != before:
                    raise RuntimeError(f'{label} changed a read-only drive')
                (out / f'{label}.e2fsck.log').write_text(driver.check(image))
                print(f'{label}: passed, e2fsck clean', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--kernel', type=Path, default=ROOT / 'target/linux/image,disk/Image')
    parser.add_argument('--linux-image', type=Path, default=test_root.LINUX)
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--clang', default='clang')
    parser.add_argument('--cpus', nargs='+', type=int, choices=range(1, 5), default=[1])
    parser.add_argument('--timeout', type=float, default=45)
    parser.add_argument('--modern', action='store_true', help='use modern ext4 feature defaults')
    parser.add_argument('--journal', action='store_true', help='use modern features with an internal journal')
    parser.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    args = guest_profile.parse_args(parser)
    if args.inodes == 4096 and not (args.modern or args.journal):
        parser.error('--inodes 4096 requires --modern or --journal')
    if args.timeout <= 0:
        parser.error('--timeout must be positive')
    try:
        run(args)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(f'remount check failed: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
