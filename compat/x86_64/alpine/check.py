#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Pass an x86-64 Alpine root between Keruba and the Linux reference."""
import argparse
from functools import partial
from pathlib import Path
import runpy
import subprocess
import sys

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE.parents[1] / 'alpine/check.py'))
BASE = runpy.run_path(str(HERE / 'base.py'))
X86 = CHECK['DISK']['X86']
SCHEMA = 'keruba-x86-alpine/1'
ROOT_SHA = '8683a325c42f02608936c08260ee3250fe90ec0562c2b0ff903788c8ddc47387'
GUEST = CHECK['Observations']('x86_64', [
    '93c69241638bb5507938c9c6c60be12edfdc47aa94ed4292fb77264fb4ca140d  /bin/busybox',
    '5f2a69b1d2c5cce60246b32208ed7c4dec23225a140a2739a6b2b72bdf0b9504  /sbin/apk',
    'cc3e02006173e4d7c11c5d37deded8749cfe7786f71a70a5c87fa6f509714647  /lib/ld-musl-x86_64.so.1',
    'c2ddeedfb6a77dbac0e200ff83fa90e22d512db83e65dc5f818f8088c59de51b  /sbin/openrc',
], [
    '08eee682e6f041c89a61b7b95bdfcdac182d4ced3c342f57884e603ace4430ed  /usr/bin/jq',
    '59d38cbad1e15be199449f7ebc1b1d74194d9bd50fe1ea3320257264577ee4ce  /usr/lib/libjq.so.1',
    '5c2f25ea34db8ab4408ad220f8760fb037346c20f683bd16787963ac7308524f  /usr/lib/libonig.so.5',
], '9960 KiB', '10.7 MiB')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path, help='new evidence directory, or existing one for --review')
    parser.add_argument('--cache', type=Path, default=BASE['CACHE'])
    parser.add_argument('--disk', type=Path, help='pristine base image to copy (default: create offline)')
    parser.add_argument('--kernel', type=Path, help='Keruba PVH ELF built with --x86_64 --disk')
    parser.add_argument('--linux-image', type=Path, default=X86['GUESTBIN'] / 'bzImage')
    parser.add_argument('--qemu', default=X86['DEFAULT_QEMU'])
    parser.add_argument('--accel', choices=('kvm', 'tcg'), default=X86['DEFAULT_ACCEL'])
    parser.add_argument('--cpus', type=int, choices=(1, 4), help='default: both')
    parser.add_argument('--timeout', type=int, default=240, help='seconds per boot')
    parser.add_argument('--review', action='store_true', help='revisit captures and recheck each filesystem')
    args = parser.parse_args()
    if not 1 <= args.timeout <= 900:
        parser.error('choose a per-guest timeout between 1 and 900 seconds')
    try:
        CHECK['run'](args, guest=GUEST, root_sha=ROOT_SHA, linux_sha=X86['LINUX_SHA'], schema=SCHEMA,
                     create=partial(BASE['create'], cache=args.cache))
    except (OSError, KeyError, TypeError, ValueError, RuntimeError, subprocess.SubprocessError,
            CHECK['SMOKE']['SmokeError']) as error:
        sys.exit(f'Alpine x86-64 check failed: {error}')


if __name__ == '__main__':
    main()
