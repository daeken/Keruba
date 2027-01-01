#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the pthread guest probes from pinned, cached Debian toolchains."""

import argparse
import csv
import hashlib
import io
import os
from pathlib import Path
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RECIPE = HERE.parent / 'ltp'
DEFAULT_CACHE = ROOT / 'target/integration/amd64-20261231/ltp'
DEFAULT_OUTPUT = ROOT / 'target/integration/threads'
CONTAINERS = {
    'amd64': 'debian@sha256:311f7a192fd9a92b165a86b32fa3aae9005b11849bfb1db2d4fd784559ee464f',
    'arm64': 'debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f',
}

COMPILE = r"""
set -eu
umask 022
export LC_ALL=C TZ=UTC SOURCE_DATE_EPOCH=1700000000 TMPDIR=/build
arch="$1"
test "$(dpkg --print-architecture)" = "$arch"
case "$arch" in
    amd64) tuple=x86_64-linux-gnu; loader=/lib64/ld-linux-x86-64.so.2 ;;
    arm64) tuple=aarch64-linux-gnu; loader=/lib/ld-linux-aarch64.so.1 ;;
esac
root=/build/sysroot
mkdir "$root"
cd /debs
sha256sum --strict --quiet -c /pin
while read -r digest name; do
    dpkg-deb -x "$name" "$root"
done </pin
# The pinned base supplies the glibc and GCC run-time binaries that were
# already installed when the locked development packages were downloaded.
mkdir -p "$root/lib/$tuple" "$root$(dirname "$loader")"
cp -L "/lib/$tuple/libc.so.6" "/lib/$tuple/libgcc_s.so.1" "$root/lib/$tuple/"
cp -L "$loader" "$root$loader"
export PATH="$root/usr/bin:$PATH"
export LD_LIBRARY_PATH="$root/usr/lib/$tuple"
cd /build
test "$(gcc-12 -dumpfullversion)" = 12.2.0
link_math="$2"
set --
if test "$link_math" = yes; then
    cp -L "/lib/$tuple/libm.so.6" "$root/lib/$tuple/"
    set -- -frounding-math -fno-builtin-nearbyint "$root/lib/$tuple/libm.so.6"
fi
gcc-12 --sysroot="$root" -std=c17 -O2 -Wall -Wextra -Werror -fPIE -pie \
    -Wl,--build-id=none -pthread /pthread.c "$@" -o pthread
readelf -h pthread | grep 'Machine:'
readelf -l pthread | grep -F "Requesting program interpreter: $loader"
readelf -d pthread | grep -F 'Shared library: [libc.so.6]'
if test "$link_math" = yes; then
    readelf -d pthread | grep -F 'Shared library: [libm.so.6]'
fi
install -m 0755 pthread /out/pthread
"""


def bind(source, destination, *, writable=False):
    fields = ['type=bind', f'src={source}', f'dst={destination}']
    if not writable:
        fields.append('readonly')
    result = io.StringIO()
    csv.writer(result, lineterminator='').writerow(fields)
    return ['--mount', result.getvalue()]


def build(arch, cache, output, source=HERE / 'pthread.c', *, link_math=False):
    debs = (cache / f'{arch}-debs').resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix=f'build-{arch}-', dir=output) as directory:
        work = Path(directory)
        command = [
            'docker', 'run', '--rm', '--pull', 'never', '--network', 'none', '--read-only',
            '--platform', f'linux/{arch}', '--tmpfs', '/build:exec,size=512m',
            *bind(RECIPE / f'{arch}.sha256', '/pin'),
            *bind(debs, '/debs'), *bind(source, '/pthread.c'),
            *bind(work, '/out', writable=True), CONTAINERS[arch], 'sh', '-c',
            COMPILE, 'build-pthread', arch, 'yes' if link_math else 'no',
        ]
        subprocess.run(command, check=True)
        target = output / f'pthread-{arch}'
        os.replace(work / 'pthread', target)
        print(hashlib.sha256(target.read_bytes()).hexdigest(), target, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('arch', nargs='?', choices=('all', *CONTAINERS), default='all')
    parser.add_argument('--toolchains', type=Path, default=DEFAULT_CACHE,
                        help='directory containing the verified amd64-debs and arm64-debs caches')
    parser.add_argument('--out', type=Path, default=DEFAULT_OUTPUT)
    parser.add_argument('--probe', choices=('native', 'ioprio', 'cpu', 'affinity', 'limits', 'release',
                                            'files', 'tid', 'vm', 'robust', 'wake', 'failed', 'interrupt',
                                            'arguments', 'fdshare', 'locks', 'clone3', 'atfork', 'capacity', 'nice', 'policy', 'itimer', 'fault',
                                            'pair', 'phase', 'fenv', 'wake-op', 'futex2'), default='native')
    args = parser.parse_args()
    try:
        output = args.out.expanduser().resolve()
        if args.probe == 'native':
            source = HERE / 'pthread.c'
            output.mkdir(parents=True, exist_ok=True)
        else:
            source = HERE.parent / f'thread-{args.probe}/pthread.c'
            output.mkdir(parents=True, mode=0o700)
        arches = CONTAINERS if args.arch == 'all' else (args.arch,)
        for arch in arches:
            build(arch, args.toolchains.expanduser(), output, source, link_math=args.probe == 'fenv')
    except (OSError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'pthread build failed: {exc}\n')


if __name__ == '__main__':
    main()
