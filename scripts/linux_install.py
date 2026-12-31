#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Have Keruba install the pinned initrd userspace onto a new journaled root."""
import argparse
import json
from pathlib import Path
import runpy
import shlex
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
DRIVER = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
REF = DRIVER['REF']
X86 = DRIVER['X86']
sys.path.insert(0, str(ROOT / 'compat/ext4'))
import fixture
import test_root

# These are ordinary commands sent to the stock disk shell. The empty
# formatter image has no files from the host, just its lost+found directory.
INSTALL = [
    'umask 022', 'mount -n -t ext4 /dev/vda /mnt',
    '[ "$(ls -A /mnt)" = lost+found ]',
    'for d in bin dev etc home mnt proc root run sbin sys tmp usr var; do mkdir /mnt/$d; done',
    'mkdir /mnt/dev/pts /mnt/usr/bin /mnt/usr/sbin /mnt/var/log',
    'chmod 700 /mnt/root', 'chmod 1777 /mnt/tmp',
    'cp /bin/busybox /mnt/bin/busybox', 'chmod 755 /mnt/bin/busybox',
    'cmp /bin/busybox /mnt/bin/busybox',
    'for f in inittab profile passwd group; do cp /etc/$f /mnt/etc/$f; cmp /etc/$f /mnt/etc/$f; done',
    '/bin/busybox --install -s /mnt/bin',
    'ln -s /bin/busybox /mnt/sbin/init',
    '[ "$(readlink /mnt/bin/sh)" = /bin/busybox ]',
    '[ "$(ls -1A /mnt/bin | wc -l)" -eq 403 ]',
    'sync', 'umount /mnt',
]


def verify_commands(digest):
    return [
        '[ "$(stat -f -c %t /)" = ef53 ]', '[ "$(id -u)" = 0 ]',
        '[ "$(stat -c %a /bin/busybox)" = 755 ]', '[ "$(readlink /sbin/init)" = /bin/busybox ]',
        '[ "$(stat -c %a /root)" = 700 ]', '[ "$(stat -c %a /tmp)" = 1777 ]',
        '[ "$(readlink /bin/sh)" = /bin/busybox ]',
        '[ "$(readlink /proc/1/exe)" = /bin/busybox ]',
        f"echo '{digest}  /bin/busybox' | sha256sum -c -",
        '[ "$(ls -1A /bin | wc -l)" -eq 403 ]',
        '[ "$(/bin/busybox --list | sort)" = "$(ls -1A /bin | grep -vx busybox | sort)" ]',
        'for l in /bin/*; do [ "$l" = /bin/busybox ] || [ "$(readlink "$l")" = /bin/busybox ] || exit 91; done',
    ]


WRITE = [
    'echo first-boot >/tmp/check', 'sync /tmp/check',
    'mv /tmp/check /tmp/renamed', '[ "$(cat /tmp/renamed)" = first-boot ]',
    'rm /tmp/renamed', 'sync',
]
READ_ONLY = [
    '[ ! -e /tmp/check ]', '[ ! -e /tmp/renamed ]',
    'if (echo write >/tmp/check) 2>/dev/null; then exit 1; fi',
]


def boot(args, kernel, stage, steps, *, initrd=None, readonly=False):
    out = args.out
    disk = out / 'root.img'
    command = DRIVER['fixture_command'](args.qemu, kernel, initrd, disk, cpus=args.cpus,
                                        root=initrd is None, readonly=readonly,
                                        x86=getattr(args, 'x86_64', False), accel=getattr(args, 'accel', None))
    if ('-initrd' in command) != (initrd is not None):
        raise RuntimeError(f'{stage}: unexpected boot source')
    marker = f'INSTALL-OK-{stage}'
    inputs = steps + [f'[ "$(nproc)" = {args.cpus} ]', f'echo {marker}']
    (out / f'{stage}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
    (out / f'{stage}.stdin').write_bytes(test_root.shell_input(inputs))
    serial = out / f'{stage}.serial.log'
    before = test_root.digest(disk)
    print(f'{stage}: booting {kernel.name}', flush=True)
    test_root.boot(command, inputs, serial, out / f'{stage}.stderr.log', args.timeout)
    if serial.read_bytes().splitlines().count(marker.encode()) != 1:
        raise RuntimeError(f'{stage}: guest did not finish the requested operations')
    (out / f'{stage}.e2fsck.log').write_text(fixture.check(disk, x86=getattr(args, 'x86_64', False)))
    after = test_root.digest(disk)
    if readonly and before != after:
        raise RuntimeError(f'{stage}: read-only boot changed the disk')
    if stage == 'install' and before == after:
        raise RuntimeError('the installer left the disk empty')
    return {'kernel_sha256': test_root.digest(kernel), 'before': before, 'after': after,
            'initrd': initrd is not None, 'read_only': readonly}


# Exchange an ordinary compressed tree on a copy of the installed disk.
# Check the extracted executable in place, the symlink used to run it,
# and the mode and identity of two names for the configuration file.
CHECK_TREE = [
    'cmp bin/busybox /bin/busybox', '[ "$(readlink bin/echo)" = busybox ]',
    '[ "$(./bin/echo fromdisk)" = fromdisk ]', '[ "$(stat -c %a etc/settings)" = 640 ]',
    '[ "$(stat -c %h etc/settings)" = 2 ]',
    '[ "$(stat -c %i var/link)" = "$(stat -c %i etc/settings)" ]', 'cmp etc/settings var/link',
]
PACK = [
    'umask 022', 'mkdir -p /root/pkg/bin /root/pkg/etc /root/pkg/var', 'cd /root/pkg',
    'cp /bin/busybox bin/busybox', 'chmod 755 bin/busybox', 'ln -s busybox bin/echo',
    'echo first >etc/settings', 'ln etc/settings var/link', 'chmod 640 var/link',
    *CHECK_TREE, 'cd /root', 'tar -czf out.tgz pkg', 'rm -r pkg', 'sync',
]
UNPACK = ['cd /root', '[ ! -e pkg ]', 'tar -xzf out.tgz', 'cd pkg', *CHECK_TREE]
REPACK = [
    *UNPACK, '[ "$(cat etc/settings)" = first ]', 'echo second >var/link', 'cd /root',
    'tar -czf new.tgz pkg', 'mv new.tgz out.tgz', 'rm -r pkg', 'sync',
    # The reference init forces poweroff on exit. Finish its writable mount first.
    'mount -n -t ext4 -o remount,ro /dev/vda /',
]
DEPLOY = [
    *UNPACK, '[ "$(cat var/link)" = second ]', 'cd /root', 'mv pkg installed',
    'rm out.tgz', 'sync',
]
INSPECT = [
    'cd /root', '[ ! -e out.tgz ]', '[ ! -e pkg ]', 'cd installed',
    *CHECK_TREE, '[ "$(cat etc/settings)" = second ]',
]


def check_archive(args, kernel, result):
    out = args.out / 'archive'
    out.mkdir(mode=0o700)
    source = args.out / 'root.img'
    shutil.copyfile(source, out / 'root.img')
    trial = argparse.Namespace(**vars(args))
    trial.out = out
    previous = result['root_sha256']
    records = result['archive_boots'] = {}
    for name, image, steps, readonly in (
        ('keruba-pack', kernel, PACK, False),
        ('linux-repack', args.linux_image, REPACK, False),
        ('keruba-deploy', kernel, DEPLOY, False),
        ('linux-inspect', args.linux_image, INSPECT, True),
    ):
        record = boot(trial, image, name, steps, readonly=readonly)
        records[name] = record
        if record['before'] != previous:
            raise RuntimeError(f'{name}: archive disk changed between boots')
        if not readonly and record['after'] == previous:
            raise RuntimeError(f'{name}: archive disk was not updated')
        previous = record['after']
    if test_root.digest(source) != result['root_sha256']:
        raise RuntimeError('the installed image changed during the archive check')


def install(args, result):
    args.qemu = shutil.which(args.qemu)
    if not args.qemu:
        raise ValueError('missing QEMU')
    version = subprocess.check_output([args.qemu, '--version'], text=True).splitlines()[0]
    expected = 'QEMU emulator version ' + REF.QEMU_VERSION
    if not args.x86_64 and version != expected and not version.startswith(expected + ' '):
        raise ValueError(f'{expected} required, got {version}')
    result['qemu'] = version
    result['arch'] = 'x86_64' if args.x86_64 else 'aarch64'
    if args.linux_image:
        args.linux_image = args.linux_image.expanduser().resolve(strict=True)
        linux_sha = X86['LINUX_SHA'] if args.x86_64 else REF.LINUX_IMAGE_SHA
        if test_root.digest(args.linux_image) != linux_sha:
            raise ValueError('supply the pinned Linux Image for the reference boot')
    busybox = args.busybox.expanduser().read_bytes()
    archive = DRIVER['archive'](busybox, x86=args.x86_64)
    if not args.kernel:
        build = ['bash', 'scripts/linux_build.sh', '--disk']
        if args.x86_64:
            build.append('--x86_64')
        report = subprocess.run(build, cwd=ROOT, stdout=subprocess.PIPE, text=True, check=True)
        args.kernel = Path(report.stdout.splitlines()[-1])
    kernel = args.kernel.expanduser().resolve(strict=True)
    initrd = args.out / 'install.cpio'
    initrd.write_bytes(archive)
    result['archive_sha256'] = test_root.digest(initrd)
    result['busybox_sha256'] = X86['BUSYBOX_SHA'] if args.x86_64 else REF.BUSYBOX_SHA
    verify = verify_commands(result['busybox_sha256'])
    result['empty_sha256'] = fixture.create(args.out / 'root.img', journal=True, empty=True,
                                            inodes=4096, size_mib=args.size_mib, x86=args.x86_64)
    records = result['boots']
    records['install'] = boot(args, kernel, 'install', INSTALL, initrd=initrd)
    records['keruba'] = boot(args, kernel, 'keruba', verify + WRITE)
    if args.linux_image:
        records['linux'] = boot(args, args.linux_image, 'linux', verify + READ_ONLY, readonly=True)
    previous = result['empty_sha256']
    for stage, record in records.items():
        if record['before'] != previous:
            raise RuntimeError(f'{stage}: disk changed between boots')
        previous = record['after']
    result['root_sha256'] = previous
    if args.check_archive:
        check_archive(args, kernel, result)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True, help='new directory for root.img and boot logs')
    parser.add_argument('--kernel', type=Path, help='prebuilt Keruba disk Image')
    parser.add_argument('--linux-image', type=Path, help='also boot the pinned Linux Image read-only')
    parser.add_argument('--check-archive', action='store_true',
                        help='exchange a compressed application tree with Linux on a copy of root.img')
    parser.add_argument('--busybox', type=Path)
    X86['options'](parser)
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    parser.add_argument('--size-mib', type=int, default=16, help='disk capacity from 16 through 512 MiB')
    parser.add_argument('--timeout', type=int, default=600, help='seconds per boot')
    parser.add_argument('--qemu')
    args = parser.parse_args(argv)
    X86['defaults'](parser, args)
    args.qemu = args.qemu or 'qemu-system-aarch64'
    args.busybox = args.busybox or fixture.BUSYBOX
    if not 16 <= args.size_mib <= 512 or args.timeout <= 0:
        parser.error('choose 16 through 512 MiB and a positive timeout')
    if args.check_archive and not args.linux_image:
        parser.error('--check-archive needs --linux-image to repack the tree and verify the installation')
    args.out = args.out.expanduser().absolute()
    try:
        args.out.mkdir(mode=0o700, parents=True)
    except OSError as exc:
        parser.error(str(exc))
    result = {'schema': 'keruba-install/1', 'result': 'incomplete', 'cpus': args.cpus,
              'size_mib': args.size_mib, 'boots': {}}
    try:
        install(args, result)
        result['result'] = 'pass'
    except (ValueError, RuntimeError, OSError, subprocess.SubprocessError, DRIVER['SHELL']['LauncherError']) as exc:
        result.update(result='failed', detail=str(exc))
        print(f'Installation failed: {exc}', file=sys.stderr)
        return 1
    finally:
        (args.out / 'manifest.json').write_text(json.dumps(result, indent=2) + '\n')
    print(f'Installed BusyBox root at {args.out / "root.img"}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
