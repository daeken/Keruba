#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot a writable Alpine disk on x86-64 Keruba or the pinned Linux reference."""
import argparse
from pathlib import Path
import runpy
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
PROFILE = runpy.run_path(str(HERE / 'check.py'))
CHECK, X86 = PROFILE['CHECK'], PROFILE['X86']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('disk', type=Path, help='writable raw ext4 disk')
    kernels = parser.add_mutually_exclusive_group()
    kernels.add_argument('--kernel', type=Path, help='Keruba PVH ELF built with --x86_64 --disk')
    kernels.add_argument('--linux-image', type=Path, help='use the pinned Linux reference bzImage')
    parser.add_argument('--qemu', default=X86['DEFAULT_QEMU'])
    parser.add_argument('--accel', choices=('kvm', 'tcg'), default=X86['DEFAULT_ACCEL'])
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=4)
    args = parser.parse_args()
    try:
        disk = args.disk.expanduser().resolve(strict=True)
        CHECK['require'](disk.is_file(), 'supply a writable raw ext4 disk')
        kernel = args.kernel or args.linux_image
        if kernel is None:
            result = subprocess.check_output(['bash', 'scripts/linux_build.sh', '--x86_64', '--disk'],
                                             cwd=ROOT, text=True)
            kernel = Path(result.splitlines()[-1])
        kernel = kernel.expanduser().resolve(strict=True)
        if args.linux_image:
            CHECK['verify_file'](kernel, X86['LINUX_SHA'])
        qemu = CHECK['SMOKE']['executable'](args.qemu)
        system = 'linux' if args.linux_image else 'keruba'
        command = CHECK['boot_command'](qemu, kernel, disk, args.cpus, system=system,
                                        guest=PROFILE['GUEST'], accel=args.accel)
        return CHECK['DISK']['SHELL']['bridge'](command, prompts=(b'alpine:~# ',))
    except (OSError, ValueError, subprocess.SubprocessError, CHECK['SMOKE']['SmokeError']) as error:
        sys.exit(f'Alpine x86-64 boot failed: {error}')


if __name__ == '__main__':
    sys.exit(main())
