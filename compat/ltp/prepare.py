#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Fetch, then build a fixed LTP profile with no test execution on the host."""
import argparse
from pathlib import Path
import runpy
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
F = runpy.run_path(str(HERE / 'fixture.py'))
ARCHES = F['ARCHES']
require, sha = F['require'], F['sha']


def bind(host, guest, *, writable=False):
    spec = f'type=bind,src={host},dst={guest}'
    return ['--mount', spec if writable else spec + ',readonly']


def build_command(arch, cache, output=None, *, ca_file=None):
    deb = ARCHES[arch]
    container = F['IMAGES']['CONTAINERS'][arch]
    packages = cache / (deb + '-debs')
    command = ['docker', 'run', '--rm', '--platform', 'linux/' + deb, *bind(HERE, '/recipe')]
    if output is None:
        return [*command, *bind(ca_file, '/tmp/root-ca.pem'), *bind(packages, '/out', writable=True),
                container, 'sh', '/recipe/fetch-deps.sh']
    return [*command, '--network', 'none', '--tmpfs', '/build:exec,size=768m',
            *bind(cache / F['ARCHIVE'], '/ltp.tar.xz'), *bind(packages, '/debs'),
            *bind(output, '/out', writable=True), container, 'sh', '/recipe/build-in-container.sh']


def fetch(arch, cache, ca_file):
    cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    archive = cache / F['ARCHIVE']
    if not archive.exists():
        with tempfile.TemporaryDirectory(dir=cache) as temp:
            target = Path(temp) / F['ARCHIVE']
            subprocess.run(['curl', '-fsSL', '--retry', '2', '--max-time', '300',
                            '-o', target, F['URL']], check=True)
            require(sha(target) == F['SOURCE_SHA'], 'wrong upstream archive digest')
            target.rename(archive)
    require(sha(archive) == F['SOURCE_SHA'], 'changed upstream archive')
    (cache / (ARCHES[arch] + '-debs')).mkdir(exist_ok=True)
    subprocess.run(build_command(arch, cache, ca_file=ca_file.resolve(strict=True)), check=True)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('action', choices=('fetch', 'build'))
    cli.add_argument('arch', choices=ARCHES)
    cli.add_argument('cache', type=Path)
    cli.add_argument('--out', type=Path, help='new build output directory')
    cli.add_argument('--ca-file', type=Path, default=Path('/etc/ssl/cert.pem'),
                     help='host root certificates for the HTTPS download container')
    args = cli.parse_args()
    try:
        cache = args.cache.resolve()
        if args.action == 'fetch':
            fetch(args.arch, cache, args.ca_file)
        else:
            if not args.out:
                cli.error('build requires --out')
            out = args.out.resolve()
            out.mkdir(mode=0o700, parents=True)
            subprocess.run(build_command(args.arch, cache, out), check=True)
            F['binary_map'](args.arch, out)
            print(sha(out / 'SHA256SUMS'), out / 'SHA256SUMS')
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        cli.exit(1, f'LTP preparation failed: {exc}\n')


if __name__ == '__main__':
    main()
