#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build native synchronization probes from the offline pthread toolchains."""

import argparse
import hashlib
from pathlib import Path
import runpy
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
THREADS = HERE.parent / 'threads'
TOOLCHAIN = runpy.run_path(str(THREADS / 'build.py'))
BASE = runpy.run_path(str(THREADS / 'base.py'))
MACHINES = {'arm64': 'aarch64', 'amd64': 'x86_64'}


def build(arch, cache, output):
    bind = TOOLCHAIN['bind']
    debs = (cache / f'{arch}-debs').resolve(strict=True)
    target = output / f'pthread-{arch}'
    if target.exists():
        raise FileExistsError(target)
    with tempfile.TemporaryDirectory(prefix=f'build-{arch}-', dir=output) as folder:
        work = Path(folder)
        command = [
            'docker', 'run', '--rm', '--pull', 'never', '--network', 'none', '--read-only',
            '--platform', f'linux/{arch}', '--tmpfs', '/build:exec,size=512m',
            *bind(TOOLCHAIN['RECIPE'] / f'{arch}.sha256', '/pin'),
            *bind(debs, '/debs'), *bind(HERE / 'pthread.c', '/pthread.c'),
            *bind(work, '/out', writable=True), TOOLCHAIN['CONTAINERS'][arch], 'sh', '-c',
            TOOLCHAIN['COMPILE'], 'build-pthread-sync', arch,
        ]
        subprocess.run(command, check=True)
        (work / 'pthread').rename(target)
    print(hashlib.sha256(target.read_bytes()).hexdigest(), target, flush=True)
    return target


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('arch', nargs='?', choices=('all', *MACHINES), default='all')
    cli.add_argument('--toolchains', type=Path, default=TOOLCHAIN['DEFAULT_CACHE'])
    cli.add_argument('--out', type=Path, required=True, help='new directory for the native probes')
    cli.add_argument('--fixtures', action='store_true', help='also create new Ubuntu Base root images')
    args = cli.parse_args(argv)
    try:
        output = args.out.expanduser().resolve()
        output.mkdir(mode=0o700, parents=True)
        for arch in MACHINES if args.arch == 'all' else (args.arch,):
            binary = build(arch, args.toolchains.expanduser().resolve(), output)
            if args.fixtures:
                print(BASE['create'](MACHINES[arch], binary, output / arch), flush=True)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        cli.exit(1, f'pthread synchronization build: {error}\n')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
