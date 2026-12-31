#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Create an offline Alpine 3.25.1 OpenRC root disk for x86-64."""
import argparse
import hashlib
from pathlib import Path
import runpy
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
COMMON = HERE.parents[1] / 'alpine'
BASE = runpy.run_path(str(COMMON / 'base.py'))
MINI = BASE['MINI']
CACHE = Path.home() / 'keruba-oracle/alpine/x86_64'
ARCHIVE = 'alpine-minirootfs-3.25.1-x86_64.tar.gz'
URL = f'https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/{ARCHIVE}'
SHA256 = 'b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53'
REPO = 'https://dl-cdn.alpinelinux.org/alpine/v3.25/main/x86_64/'
CONTAINER = 'debian@sha256:bcaa875e17c4f1b71b5713e1ae5ae9ae71d1c4613ddd356fce7a6f5c27b6a82e'
INITTAB = BASE['INITTAB'].replace(b'ttyAMA0', b'ttyS0')


def tools(script, *args):
    return ['docker', 'run', '--rm', '-i', '--platform', 'linux/amd64',
            '--network', 'none', '--pull', 'never', CONTAINER,
            'sh', '-c', 'mkdir /work && cd /work || exit 1\n' + script,
            'fixture', *map(str, args)]


def inputs(cache):
    return BASE['inputs'](cache, archive=ARCHIVE, url=URL, sha256=SHA256,
                          pins=HERE / 'packages.sha256', repo=REPO)


def stage(cache):
    return BASE['stage_inputs'](inputs(cache), tools(BASE['_STAGE']))


def format_archive(output, archive, digest, *, normalize_dirs=False):
    return MINI['create_from_archive'](output, archive, digest, inittab=INITTAB, tools=tools, x86=True,
                                       normalize_dirs=normalize_dirs)


def create(output, cache=CACHE):
    output = Path(output).expanduser()
    if output.exists():
        raise FileExistsError(output)
    root = stage(cache)
    with tempfile.TemporaryDirectory(prefix='keruba-alpine-x86-') as directory:
        archive = Path(directory) / 'alpine-base.tar.gz'
        archive.write_bytes(root)
        return format_archive(output, archive, hashlib.sha256(root).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    fetch = commands.add_parser('fetch', help='download and verify the pinned Alpine archives')
    fetch.add_argument('--cache', type=Path, default=CACHE)
    build = commands.add_parser('create', help='build a journaled ext4 root with the offline cache')
    build.add_argument('output', type=Path)
    build.add_argument('--cache', type=Path, default=CACHE)
    args = parser.parse_args()
    try:
        if args.command == 'fetch':
            BASE['fetch_inputs'](inputs(args.cache))
        else:
            print(create(args.output, args.cache), args.output)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        parser.exit(1, f'Alpine base failed: {error}\n')


if __name__ == '__main__':
    main()
