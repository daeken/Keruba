#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Open a serial root shell on an Ubuntu Base disk."""
import argparse
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BASE = runpy.run_path(str(HERE / 'base.py'))
DISK = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
SMOKE = runpy.run_path(str(ROOT / 'scripts/linux_smoke.py'))
NETWORK = runpy.run_path(str(HERE.parent / 'dropbear/run-ssh-reference.py'))
REF = DISK['REF']
KERUBA_RELEASE = '6.12.121-keruba'
LINUX = Path.home() / 'keruba-oracle' / REF.LINUX_VERSION / 'out/Image'
BASE_SHA = '4b7db6b05adea69142bedb7bccf464b170cabfcc2c5352b5abb037d50a30fa50'
PROMPT = b'ubuntu# '
sha = NETWORK['sha']


def identity(system, *, legacy=False, machine='aarch64'):
    if legacy:
        return 'Keruba aarch64' if system == 'keruba' else 'Linux aarch64'
    release = KERUBA_RELEASE if system == 'keruba' else REF.LINUX_VERSION
    return f'Linux {release} {machine}'


def qemu_binary(name):
    qemu = SMOKE['executable'](name)
    version = subprocess.check_output([qemu, '--version'], text=True).partition('\n')[0]
    expected = f'QEMU emulator version {REF.QEMU_VERSION}'
    if version != expected and not version.startswith(expected + ' '):
        raise ValueError(f'expected {expected}, got {version}')
    return qemu


def linux_image(path=LINUX):
    image = Path(path).expanduser().resolve(strict=True)
    if sha(image) != REF.LINUX_IMAGE_SHA:
        raise ValueError(f'unexpected SHA-256 for the reference Linux Image: {image}')
    return image


def keruba_image(path=None, *, server_root=False):
    if path is None:
        profile = '--server-root' if server_root else '--large-root'
        build = subprocess.check_output(['bash', 'scripts/linux_build.sh', '--network', profile],
                                        cwd=ROOT, text=True)
        path = build.splitlines()[-1]
    return Path(path).expanduser().resolve(strict=True)


def prepare_disk(output, source=None):
    if source is None:
        digest = BASE['create'](output)
    else:
        with Path(source).expanduser().open('rb') as original, output.open('xb') as target:
            shutil.copyfileobj(original, target)
        digest = sha(output)
    if digest != BASE_SHA:
        raise ValueError(f'expected the pristine Ubuntu Base disk, got SHA-256 {digest}')
    return digest


def command(qemu, kernel, disk, cpus):
    """Use a direct ext4 root, restricted network and a VirtIO entropy device."""
    argv = DISK['fixture_command'](qemu, kernel, None, disk, cpus=cpus, root=True)
    net = NETWORK['qemu_command'](qemu, kernel, '', None, None, cpus=cpus)
    nic = argv.index('-nic')
    argv[nic:nic + 2] = net[net.index('-netdev'):net.index('-kernel')]
    return argv


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    kernel = cli.add_mutually_exclusive_group()
    kernel.add_argument('--kernel', type=Path, help='prebuilt network-enabled Keruba Image with large-root')
    kernel.add_argument('--linux', action='store_true', help='boot the pinned Linux reference')
    disks = cli.add_mutually_exclusive_group()
    disks.add_argument('--disk', type=Path, help='pristine Ubuntu Base image to copy (default: build offline)')
    disks.add_argument('--writable', type=Path, help='boot and modify an existing Ubuntu Base disk in place')
    cli.add_argument('--qemu', default='qemu-system-aarch64')
    cli.add_argument('--cpus', type=int, choices=(1, 4), default=4)
    args = cli.parse_args(argv)
    try:
        qemu = qemu_binary(args.qemu)
        image = linux_image() if args.linux else keruba_image(args.kernel)
        if args.writable is not None:
            disk = args.writable.expanduser().resolve(strict=True)
            if not disk.is_file():
                raise ValueError(f'expected an Ubuntu Base image file: {disk}')
            print(f'Opening a local root shell. Changes will persist in {disk}.', file=sys.stderr)
            return DISK['SHELL']['bridge'](command(qemu, image, disk, args.cpus), prompts=(PROMPT,))
        with tempfile.TemporaryDirectory(prefix='keruba-ubuntu-') as staging:
            disk = Path(staging) / 'root.img'
            prepare_disk(disk, args.disk)
            print('Opening a local root shell. This guest disk is discarded on exit.', file=sys.stderr)
            return DISK['SHELL']['bridge'](command(qemu, image, disk, args.cpus), prompts=(PROMPT,))
    except (SMOKE['SmokeError'], OSError, RuntimeError, ValueError, subprocess.SubprocessError) as exc:
        cli.exit(1, f'Ubuntu console failed: {exc}\n')


if __name__ == '__main__':
    sys.exit(main())
