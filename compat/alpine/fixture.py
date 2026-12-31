#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build an offline, journaled ext4 Alpine minirootfs image.

The pinned archive is never downloaded implicitly. `fetch` is an explicit,
exclusive download. Images are assembled inside the ext4 fixture's pinned,
network-isolated container without host mounts.
"""
import argparse
import hashlib
import io
from pathlib import Path
import runpy
import subprocess
import tarfile
import tempfile
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
EXT4 = runpy.run_path(str(ROOT / 'compat/ext4/fixture.py'))
ARCHIVE = Path('~/keruba-oracle/alpine/aarch64/alpine-minirootfs-3.25.1-aarch64.tar.gz').expanduser()
SHA256 = 'ec3045bc27d4fdb0a6f4405f7f8a71058477832225c03f853f062e949d442964'
URL = 'https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/aarch64/alpine-minirootfs-3.25.1-aarch64.tar.gz'
INITTAB = b'::sysinit:/bin/mount -t proc proc /proc\nttyAMA0::wait:-/bin/sh\n::once:/bin/busybox poweroff -f\n'

_CREATE = r'''set -eu
export E2FSPROGS_FAKE_TIME=1700000000 TZ=UTC LC_ALL=C
tar xf -
mkdir root
tar -xzf archive.tar.gz -C root
# The official archive has a regular inittab; reject surprises instead of
# following a symlink outside the tree.
test -f root/etc/inittab && test ! -L root/etc/inittab
cat inittab > root/etc/inittab
chmod 644 root/etc/inittab
touch -d @1700000000 root/etc/inittab
# Appending files after their directory's archive entry can update the
# directory's mtime during extraction. The staged SSH archive uses a fixed epoch.
if [ "$2" = normalize ]; then
  find root -type d -exec touch -d @1700000000 {} +
fi
truncate -s 67108864 image
mke2fs -q -F -t ext4 -b 4096 -I 256 -N 4096 -m 0 -U "$1" -E "hash_seed=$1,root_owner=0:0,nodiscard,lazy_itable_init=0" -O has_journal -d root image
# mke2fs copies extraction-time atime and ctime from the staging directory.
# Normalize those fields on allocated inodes; debugfs updates inode checksums.
i=1
while [ "$i" -le 4096 ]; do printf 'testi <%s>\n' "$i"; i=$((i + 1)); done > tests
debugfs -f tests image > allocated 2>/dev/null
awk '/Inode [0-9]+ is marked in use/ {print "set_inode_field <" $2 "> atime 1700000000"; print "set_inode_field <" $2 "> ctime 1700000000"}' allocated > normalize
debugfs -w -f normalize image >/dev/null 2>&1
e2fsck -fn image >&2
cat image
'''


def _verified_archive(archive, sha256):
    data = Path(archive).expanduser().read_bytes()
    actual = hashlib.sha256(data).hexdigest()
    if actual != sha256.lower():
        raise ValueError(f'archive SHA-256 mismatch: expected {sha256}, got {actual}')
    return data


def fetch(output=ARCHIVE):
    """Download the pinned archive only when called explicitly; never overwrite."""
    return fetch_verified(URL, SHA256, output)


def fetch_verified(url, sha256, output):
    output = Path(output).expanduser()
    output.parent.mkdir(parents=True, exist_ok=True)
    # Create the destination first, exclusively, so an existing file is untouched.
    with output.open('xb') as target:
        try:
            with urllib.request.urlopen(url, timeout=90) as response:
                data = response.read()
            if hashlib.sha256(data).hexdigest() != sha256:
                raise ValueError(f'downloaded archive SHA-256 mismatch for {output.name}')
            target.write(data)
        except BaseException:
            target.close()
            output.unlink()
            raise
    return sha256


def create_from_archive(output, archive, sha256, *, inittab=INITTAB, tools=EXT4['tools'], x86=False,
                        normalize_dirs=False):
    """Format a checksum-verified tarball; optional bytes replace /etc/inittab.

    This accepts a caller-selected SHA-256 for alternative archives. The caller
    is responsible for choosing a trustworthy checksum and tarball.
    """
    if not isinstance(inittab, bytes):
        raise TypeError('inittab must be bytes')
    data = _verified_archive(archive, sha256)
    payload = io.BytesIO()
    with tarfile.open(fileobj=payload, mode='w') as tar:
        for name, content in [('archive.tar.gz', data), ('inittab', inittab)]:
            info = tarfile.TarInfo(name)
            info.size = len(content)
            info.mtime = 0
            tar.addfile(info, io.BytesIO(content))
    with tempfile.NamedTemporaryFile() as generated:
        mode = 'normalize' if normalize_dirs else 'preserve'
        proc = subprocess.run(tools(_CREATE, EXT4['UUID'], mode), input=payload.getvalue(),
                              stdout=generated, stderr=subprocess.PIPE)
        if proc.returncode:
            raise RuntimeError('Alpine fixture creation failed:\n' + proc.stderr.decode(errors='replace'))
        generated.flush()
        EXT4['_check_generated_geometry'](generated, 64, 32768, 1)
        if x86:
            EXT4['check'](generated.name, x86=True)
        else:
            EXT4['check'](generated.name)
        generated.seek(0)
        digest = hashlib.sha256()
        zero = bytes(1024 * 1024)
        with Path(output).expanduser().open('xb') as target:
            while chunk := generated.read(len(zero)):
                digest.update(chunk)
                if chunk == zero:
                    target.seek(len(chunk), 1)
                else:
                    target.write(chunk)
            target.truncate()
    return digest.hexdigest()


def create(output, archive=ARCHIVE):
    """Build the pinned Alpine image exclusively and return its SHA-256."""
    return create_from_archive(output, archive, SHA256)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    build = sub.add_parser('create')
    build.add_argument('output', type=Path)
    build.add_argument('--archive', type=Path, default=ARCHIVE)
    download = sub.add_parser('fetch')
    download.add_argument('output', nargs='?', type=Path, default=ARCHIVE)
    args = parser.parse_args(argv)
    try:
        print(create(args.output, args.archive) if args.command == 'create' else fetch(args.output))
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f'Alpine fixture failed: {error}\n')


if __name__ == '__main__':
    main()
