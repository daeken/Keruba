#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Prepare pristine thread gate fixtures for one guest architecture."""
import argparse
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
COMPAT = HERE.parent
ARCHES = {'aarch64': 'arm64', 'x86_64': 'amd64'}
GLIBC = {
    'native': 'threads',
    'exit': 'thread-exit',
    'sync': 'thread-sync',
    'process': 'thread-process',
    'requeue': 'thread-requeue',
    'procfs': 'thread-proc',
    'ioprio': 'threads',
    'cpu': 'threads',
    'affinity': 'threads',
    'limits': 'threads',
    'release': 'threads',
    'files': 'threads',
    'tid': 'threads',
    'vm': 'threads',
    'robust': 'threads',
    'wake': 'threads',
    'failed': 'threads',
    'interrupt': 'threads',
    'arguments': 'threads',
    'fdshare': 'threads',
    'locks': 'threads',
    'clone3': 'threads',
    'atfork': 'threads',
    'capacity': 'threads',
    'nice': 'threads',
    'policy': 'threads',
    'itimer': 'threads',
    'fault': 'threads',
    'fenv': 'threads',
    'wake-op': 'threads',
    'futex2': 'threads',
}


def run(script, *args):
    subprocess.run([sys.executable, '-B', COMPAT / script, *map(str, args)], check=True)


def build(args, staging, suite):
    out = staging / suite
    if suite == 'musl':
        options = []
        for flag, value in (('--archive', args.archive), ('--headers', args.headers), ('--clang', args.clang)):
            if value is not None:
                options.extend((flag, value))
        run('alpine/threads/build.py', args.arch, out, *options)
        return out / 'root.img'

    deb = ARCHES[args.arch]
    toolchains = ['--toolchains', args.toolchains] if args.toolchains is not None else []
    builder = f'{GLIBC[suite]}/build.py'
    if GLIBC[suite] == 'threads':
        probe = ['--probe', suite] if suite != 'native' else []
        run(builder, deb, '--out', out, *probe, *toolchains)
        fixture = out / deb
        run('threads/base.py', 'create', args.arch, fixture, '--binary', out / f'pthread-{deb}')
    else:
        run(builder, deb, '--out', out, '--fixtures', *toolchains)
        fixture = out / deb
    return fixture / 'root.img'


def prepare(args):
    output = args.out.expanduser()
    output.mkdir(mode=0o700, parents=True)
    output = output.resolve()
    with tempfile.TemporaryDirectory(prefix='.build-', dir=output) as directory:
        images = {}
        for suite in (*GLIBC, 'musl'):
            print(f'Building {args.arch} {suite} fixture', flush=True)
            try:
                image = build(args, Path(directory), suite)
                if image.is_symlink() or not image.is_file():
                    raise ValueError(f'builder did not produce {image}')
                image.chmod(0o444)
                with image.open('rb') as stream:
                    digest = hashlib.file_digest(stream, 'sha256').hexdigest()
                images[f'{suite}.img'] = (image, digest)
            except (OSError, ValueError, subprocess.SubprocessError) as exc:
                raise RuntimeError(f'{suite} fixture failed: {exc}') from exc

        # Keep sparse images on the same filesystem and reject any name collision.
        for name, (image, _) in images.items():
            (output / name).hardlink_to(image)

    print(f'{args.arch} fixture SHA-256 hashes in {output}')
    for name, (_, digest) in images.items():
        print(f'{digest}  {name}')


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('arch', choices=ARCHES)
    cli.add_argument('out', type=Path, help='new output directory for the guest images')
    cli.add_argument('--toolchains', type=Path, help='cached Debian package directory for glibc builds')
    cli.add_argument('--archive', type=Path, help='cached Alpine minirootfs archive')
    cli.add_argument('--headers', type=Path, help='cached musl development APK')
    cli.add_argument('--clang', help='Clang executable for the musl build')
    args = cli.parse_args(argv)
    try:
        prepare(args)
    except (OSError, RuntimeError) as exc:
        cli.exit(1, f'Thread fixture preparation failed: {exc}\n')


if __name__ == '__main__':
    main()
