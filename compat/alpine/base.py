#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Prepare an AArch64 Alpine base system with OpenRC and local apk files."""
import argparse
import hashlib
import io
from pathlib import Path
import re
import runpy
import subprocess
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
MINI = runpy.run_path(str(HERE / 'fixture.py'))
CACHE = MINI['ARCHIVE'].parent
REPO = 'https://dl-cdn.alpinelinux.org/alpine/v3.25/main/aarch64/'
# Only the signed Alpine packages are used. The four under /opt/apks are
# deliberately left uninstalled so the running guest can install them.
EXTRAS = ('ed', 'jq', 'oniguruma', 'tree')
INITTAB = (HERE / 'inittab').read_bytes()

# A normal chroot within an offline arm64 container runs Alpine's own apk
# and package scripts. Nothing from the host is mounted in the container.
# No binfmt registrations, loop devices or elevated Docker privileges.
_STAGE = r"""set -eu
umask 022
export LC_ALL=C TZ=UTC
tar xf -
mkdir fs
tar xzf root.tar.gz -C fs
mkdir -p fs/opt/apks
mv extras/*.apk fs/opt/apks/
mv packages fs/root/packages
# Staging needs an output sink for the scripts, not a persistent device.
: >fs/dev/null
: >fs/empty-repositories
chroot fs /bin/sh -ec '/sbin/apk --no-network --no-cache --repositories-file /empty-repositories add /root/packages/*.apk' >&2
chroot fs /sbin/apk --no-network --repositories-file /empty-repositories info -e alpine-base openrc >&2
echo alpine >fs/etc/hostname
chroot fs /sbin/rc-update add hostname boot >&2
chroot fs /sbin/rc-update add local default >&2
rm -r fs/root/packages
# Omit the timestamped log of the host-side installation.
rm -f fs/dev/null fs/empty-repositories fs/var/log/apk.log
tar --sort=name --numeric-owner --mtime=@1700000000 --format=gnu -C fs -cf staged.tar .
gzip -n -c staged.tar
"""


def inputs(cache, *, archive=MINI['ARCHIVE'].name, url=MINI['URL'], sha256=MINI['SHA256'],
           pins=HERE / 'packages.sha256', repo=REPO):
    """Map paths and pinned digests to deterministic staging paths."""
    cache = Path(cache).expanduser()
    yield cache / archive, url, sha256, 'root.tar.gz'
    seen = set()
    for line in pins.read_text().splitlines():
        digest, filename = line.split()
        if not re.fullmatch('[a-f0-9]{64}', digest) or not re.fullmatch(r'[\w.+-]+\.apk', filename):
            raise ValueError('invalid package pin')
        package = filename.rsplit('-', 2)[0]
        if package in seen:
            raise ValueError(f'duplicate package {package}')
        seen.add(package)
        destination = 'extras' if package in EXTRAS else 'packages'
        yield cache / 'packages' / filename, repo + filename, digest, f'{destination}/{filename}'
    if not set(EXTRAS).issubset(seen):
        raise ValueError('missing offline package')


def fetch(cache=CACHE):
    """A verified cache is reusable. Never replace a mismatched file."""
    fetch_inputs(inputs(cache))


def fetch_inputs(archives):
    for path, url, digest, _ in archives:
        if path.exists():
            MINI['_verified_archive'](path, digest)
        else:
            MINI['fetch_verified'](url, digest, path)
        print(f'Verified {path.name}', flush=True)


def stage(cache):
    command = MINI['EXT4']['tools'](_STAGE)
    command[2:2] = ['--platform', 'linux/arm64']
    return stage_inputs(inputs(cache), command)


def stage_inputs(archives, command):
    payload = io.BytesIO()
    with tarfile.open(fileobj=payload, mode='w') as tar:
        for path, _, digest, dest in archives:
            data = MINI['_verified_archive'](path, digest)
            info = tarfile.TarInfo(dest)
            info.size = len(data)
            info.mode = 0o644
            tar.addfile(info, io.BytesIO(data))
    result = subprocess.run(command, input=payload.getvalue(), capture_output=True)
    if result.returncode:
        raise RuntimeError('Alpine installation failed:\n' + result.stderr.decode(errors='replace'))
    return result.stdout


def create(output, cache=CACHE):
    """Create a fresh raw ext4 image. Automatic network access is disabled."""
    output = Path(output).expanduser()
    if output.exists():
        raise FileExistsError(output)
    root = stage(cache)
    with tempfile.TemporaryDirectory(prefix='keruba-alpine-') as directory:
        archive = Path(directory) / 'alpine-base.tar.gz'
        archive.write_bytes(root)
        return MINI['create_from_archive'](output, archive, hashlib.sha256(root).hexdigest(),
                                           inittab=INITTAB)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    get = commands.add_parser('fetch', help='download missing archives and verify all SHA-256 pins')
    get.add_argument('--cache', default=CACHE, type=Path)
    build = commands.add_parser('create', help='use the offline cache to build a journaled ext4 root')
    build.add_argument('output', type=Path)
    build.add_argument('--cache', default=CACHE, type=Path)
    args = parser.parse_args(argv)
    try:
        if args.command == 'fetch':
            fetch(args.cache)
        else:
            print(create(args.output, args.cache), args.output)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Alpine base failed: {exc}\n')


if __name__ == '__main__':
    main()
