#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build native glibc exit probes from the cached pthread toolchains."""
import argparse
import hashlib
import os
from pathlib import Path
import runpy
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
THREADS = HERE.parent / 'threads'
TOOLCHAIN = runpy.run_path(str(THREADS / 'build.py'))
BASE = runpy.run_path(str(THREADS / 'base.py'))
OUTPUT = TOOLCHAIN['DEFAULT_OUTPUT'] / 'exit-agent'
MACHINES = {'arm64': 'aarch64', 'amd64': 'x86_64'}


def build(arch, cache, output=OUTPUT):
    bind = TOOLCHAIN['bind']
    debs = (cache / f'{arch}-debs').resolve(strict=True)
    output.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=f'build-{arch}-', dir=output) as folder:
        work = Path(folder)
        command = [
            'docker', 'run', '--rm', '--pull', 'never', '--network', 'none', '--read-only',
            '--platform', f'linux/{arch}', '--tmpfs', '/build:exec,size=512m',
            *bind(TOOLCHAIN['RECIPE'] / f'{arch}.sha256', '/pin'),
            *bind(debs, '/debs'), *bind(HERE / 'pthread.c', '/pthread.c'),
            *bind(work, '/out', writable=True), TOOLCHAIN['CONTAINERS'][arch], 'sh', '-c',
            TOOLCHAIN['COMPILE'], 'build-pthread-exit', arch,
        ]
        subprocess.run(command, check=True)
        target = output / f'pthread-{arch}'
        os.replace(work / 'pthread', target)
    print(hashlib.sha256(target.read_bytes()).hexdigest(), target, flush=True)
    return target


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('arch', nargs='?', choices=('all', *MACHINES), default='all')
    cli.add_argument('--toolchains', type=Path, default=TOOLCHAIN['DEFAULT_CACHE'])
    cli.add_argument('--out', type=Path, help='new directory for the native probes')
    cli.add_argument('--fixtures', action='store_true', help='also create new Ubuntu Base root images')
    args = cli.parse_args()
    try:
        output = OUTPUT
        if args.out is not None:
            output = args.out.expanduser()
            output.mkdir(mode=0o700, parents=True)
            output = output.resolve()
        for arch in MACHINES if args.arch == 'all' else (args.arch,):
            binary = build(arch, args.toolchains.expanduser().resolve(), output)
            if args.fixtures:
                print(BASE['create'](MACHINES[arch], binary, output / arch))
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as exc:
        cli.exit(1, f'pthread exit build: {exc}\n')


if __name__ == '__main__':
    main()
