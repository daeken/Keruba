#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot an x86-64 Ubuntu disk in a local, serial-only q35 VM."""
import argparse
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
BASE = runpy.run_path(str(HERE / 'base_check.py'))
IMAGES, X86, SMOKE, ROOT = (BASE[key] for key in ('IMAGES', 'X86', 'SMOKE', 'ROOT'))
CLOUD = runpy.run_path(str(ROOT / 'compat/ubuntu/cloud_check.py'))
CONSOLE = CLOUD['CONSOLE']
OPTIONS = CLOUD['SYSTEMD_CONSOLE']
require, sha = BASE['require'], BASE['sha']


def command(profile, qemu, kernel, disk, cpus, *, accel='kvm', ram_mib=512):
    # In all four profiles Ubuntu's own /sbin/init is on the root disk.
    # VirtIO RNG and network match the network build. No port is forwarded.
    argv = X86['qemu_command'](qemu, kernel, None, cpus=cpus, accel=accel, network=True,
                               disk=disk, root=True)
    require(type(ram_mib) is int and ram_mib >= 512, 'invalid guest RAM')
    argv[argv.index('-m') + 1] = f'{ram_mib}M'
    index = argv.index('-append') + 1
    argv[index] = argv[index].replace(' quiet ', ' ')
    if profile != 'base':
        argv[index] += ' systemd.log_target=console systemd.show_status=yes systemd.log_color=no'
    if profile == 'cloud':
        argv[index] += ' ' + OPTIONS['CLOUD_OPTIONS'] + ' ' + OPTIONS['OFFLINE_CONSOLE']
    return argv


def keruba(profile, path):
    if path is not None:
        return Path(path).expanduser().resolve(strict=True)
    memory = '--server-root' if profile == 'cloud' else '--large-root'
    build = subprocess.check_output(
        ['bash', 'scripts/linux_build.sh', '--x86_64', '--network', memory], cwd=ROOT, text=True)
    return Path(build.splitlines()[-1]).resolve(strict=True)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('profile', choices=tuple(IMAGES['PROFILES']))
    cli.add_argument('disk', type=Path, help='writable raw ext4 image, changes persist')
    kernels = cli.add_mutually_exclusive_group()
    kernels.add_argument('--kernel', type=Path, help='Keruba network PVH ELF for this profile')
    kernels.add_argument('--linux-image', type=Path, help='use the pinned Linux distro reference')
    cli.add_argument('--cpus', type=int, choices=range(1, 5), default=4)
    cli.add_argument('--ram-mib', type=int, default=512, help='guest RAM in MiB (default 512)')
    cli.add_argument('--accel', choices=('kvm', 'tcg'), default=X86['DEFAULT_ACCEL'])
    cli.add_argument('--qemu', default=X86['DEFAULT_QEMU'])
    cli.add_argument('--disposable', action='store_true', help='run on a fresh copy of a pinned pristine disk')
    args = cli.parse_args(argv)
    if args.ram_mib < 512:
        cli.error('expected at least 512 MiB')
    if args.ram_mib != 512 and not (args.kernel or args.linux_image):
        cli.error('choose a dynamic disk kernel or Linux for a larger guest')
    try:
        source = args.disk.expanduser().resolve(strict=True)
        require(source.is_file(), 'expected a local raw image')
        qemu = SMOKE['executable'](args.qemu)
        if args.linux_image:
            kernel = args.linux_image.expanduser().resolve(strict=True)
            require(sha(kernel) == BASE['LINUX_SHA'], 'unexpected reference Linux bzImage')
        else:
            kernel = keruba(args.profile, args.kernel)
        with tempfile.TemporaryDirectory(prefix='keruba-ubuntu-') as work:
            disk = source
            if args.disposable:
                disk = Path(work) / 'root.img'
                IMAGES['prepare_disk'](args.profile, disk, source)
            else:
                IMAGES['check'](args.profile, disk)
            cmd = command(args.profile, qemu, kernel, disk, args.cpus,
                          accel=args.accel, ram_mib=args.ram_mib)
            if args.profile == 'server':
                status = subprocess.call(cmd, stdin=subprocess.DEVNULL)
            else:
                status = CONSOLE['DISK']['SHELL']['bridge'](cmd, prompts=(CONSOLE['PROMPT'],))
            if not status:
                IMAGES['check'](args.profile, disk)
            return status
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError, SMOKE['SmokeError']) as error:
        cli.exit(1, f'Ubuntu x86-64 boot failed: {error}\n')


if __name__ == '__main__':
    sys.exit(main())
