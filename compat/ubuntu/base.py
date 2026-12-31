#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build a journaled AArch64 Ubuntu Base disk with a local serial console."""
import argparse
import hashlib
import io
import os
from pathlib import Path
import runpy
import subprocess
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
ALPINE = runpy.run_path(str(HERE.parent / 'alpine/fixture.py'))
EXT4 = ALPINE['EXT4']
ARCHIVE = Path('~/keruba-oracle/ubuntu/aarch64/ubuntu-base-26.04.1-base-arm64.tar.gz').expanduser()
SHA256 = '5a1906794ced63a71a8119c3f211ef5f0bbe0a243001b4bbd41fdf80c5b219fd'
URL = 'https://cdimage.ubuntu.com/ubuntu-base/releases/26.04/release/' + ARCHIVE.name
BUSYBOX = EXT4['BUSYBOX']
BUSYBOX_SHA256 = EXT4['BUSYBOX_SHA256']
SIZE_MIB = 256
INODES = 8192

# Extraction runs as root only inside the offline formatter. Keep the tar's
# numeric owners, modes, symlinks and hardlinks without executing its programs.
_POPULATE_ROOT = r'''set -eu
export E2FSPROGS_FAKE_TIME=1700000000 TZ=UTC LC_ALL=C
umask 022
tar xf -
mkdir root
tar --numeric-owner --same-owner --same-permissions -xzf archive.tar.gz -C root
touch -m -d "@$E2FSPROGS_FAKE_TIME" root
'''

# Ubuntu Base has no init. The bootstrap lives alongside its package files.
# Copy just the parent timestamps back after adding the new directory entries.
_BOOTSTRAP = r'''
for dir in etc opt usr/sbin; do
    test -d "root/$dir" && test ! -L "root/$dir" || exit 1
done
for file in etc/inittab opt/keruba usr/sbin/init; do
    test ! -e "root/$file" && test ! -L "root/$file" || exit 1
done
touch -r root/etc etc-time
touch -r root/opt opt-time
touch -r root/usr/sbin sbin-time
install -d -m 0755 root/opt/keruba
install -m 0755 busybox root/opt/keruba/busybox
install -m 0644 inittab root/etc/inittab
install -m 0644 console.sh root/opt/keruba/console.sh
ln -s /opt/keruba/busybox root/usr/sbin/init
touch -hm -d "@$E2FSPROGS_FAKE_TIME" root/etc/inittab root/opt/keruba \
    root/opt/keruba/busybox root/opt/keruba/console.sh root/usr/sbin/init
touch -m -r etc-time root/etc
touch -m -r opt-time root/opt
touch -m -r sbin-time root/usr/sbin
'''

_FORMAT_TO_FILE = r'''
truncate -s "$1" image
mke2fs -q -F -t ext4 -b 4096 -I 256 -N "$2" -m 0 -U "$3" \
    -E "hash_seed=$3,root_owner=0:0,nodiscard,lazy_itable_init=0,lazy_journal_init=0" \
    -O has_journal -d root image
# The formatter copies inode timestamps from the host staging tree. Normalize
# extraction-dependent fields and let debugfs refresh the inode checksums.
i=1
while [ "$i" -le "$2" ]; do printf 'testi <%s>\n' "$i"; i=$((i + 1)); done > tests
debugfs -f tests image > allocated 2>/dev/null
awk '/Inode [0-9]+ is marked in use/ {
    print "set_inode_field <" $2 "> atime " ENVIRON["E2FSPROGS_FAKE_TIME"]
    print "set_inode_field <" $2 "> ctime " ENVIRON["E2FSPROGS_FAKE_TIME"]
}' allocated > normalize
debugfs -w -f normalize image >/dev/null 2>&1
'''
_FORMAT = _FORMAT_TO_FILE + 'cat image\n'


def fetch(output=ARCHIVE):
    """Verify a cached Ubuntu archive or explicitly fetch the pinned release."""
    output = Path(output).expanduser()
    if output.exists():
        ALPINE['_verified_archive'](output, SHA256)
        return SHA256
    return ALPINE['fetch_verified'](URL, SHA256, output)


def _payload(archive, busybox, *, archive_sha=SHA256, busybox_sha=BUSYBOX_SHA256, tty=b'ttyAMA0'):
    ubuntu = ALPINE['_verified_archive'](archive, archive_sha)
    executable = Path(busybox).expanduser().read_bytes()
    if hashlib.sha256(executable).hexdigest() != busybox_sha:
        raise ValueError('BusyBox does not match the pinned SHA-256')
    payload = io.BytesIO()
    entries = [('archive.tar.gz', ubuntu), ('busybox', executable),
               ('inittab', (HERE / 'inittab').read_bytes().replace(b'ttyAMA0', tty)),
               ('console.sh', (HERE / 'console.sh').read_bytes())]
    with tarfile.open(fileobj=payload, mode='w') as tar:
        for name, content in entries:
            info = tarfile.TarInfo(name)
            info.size = len(content)
            tar.addfile(info, io.BytesIO(content))
    return payload.getvalue()


def create(output, archive=ARCHIVE, busybox=BUSYBOX):
    """Create a new disk offline and return the SHA-256 of all its bytes."""
    output = Path(output).expanduser()
    if output.exists() or output.is_symlink():
        raise FileExistsError(output)
    payload = _payload(archive, busybox)
    command = EXT4['tools'](_POPULATE_ROOT + _BOOTSTRAP + _FORMAT,
                            SIZE_MIB << 20, INODES, EXT4['UUID'])
    with tempfile.NamedTemporaryFile(dir=output.parent) as generated:
        proc = subprocess.run(command, input=payload, stdout=generated, stderr=subprocess.PIPE)
        if proc.returncode:
            raise RuntimeError('formatter failed:\n' + proc.stderr.decode(errors='replace'))
        generated.flush()
        EXT4['_check_generated_geometry'](generated, SIZE_MIB, 32768, 2)
        generated.seek(1024)
        if int.from_bytes(generated.read(4), 'little') != INODES:
            raise RuntimeError('formatter changed the requested inode count')
        generated.seek(1024 + 0x5c)
        if not int.from_bytes(generated.read(4), 'little') & 0x4:
            raise RuntimeError('formatter did not create an ext4 journal')
        EXT4['check'](generated.name)
        generated.seek(0)
        digest = hashlib.sha256()
        zero = bytes(1 << 20)
        # Publish a complete checked sparse image exclusively, even when two
        # processes race to build the same destination.
        with tempfile.NamedTemporaryFile(dir=output.parent) as sparse:
            while chunk := generated.read(len(zero)):
                digest.update(chunk)
                if chunk == zero:
                    sparse.seek(len(chunk), os.SEEK_CUR)
                else:
                    sparse.write(chunk)
            sparse.truncate()
            sparse.flush()
            os.link(sparse.name, output)
    return digest.hexdigest()


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    sub = cli.add_subparsers(dest='command', required=True)
    download = sub.add_parser('fetch', help='download and verify the official Ubuntu Base archive')
    download.add_argument('output', nargs='?', type=Path, default=ARCHIVE)
    build = sub.add_parser('create', help='build a journaled ext4 root from local inputs')
    build.add_argument('output', type=Path)
    build.add_argument('--archive', type=Path, default=ARCHIVE)
    build.add_argument('--busybox', type=Path, default=BUSYBOX)
    args = cli.parse_args(argv)
    try:
        if args.command == 'fetch':
            digest = fetch(args.output)
        else:
            digest = create(args.output, args.archive, args.busybox)
        print(digest, args.output)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as exc:
        cli.exit(1, f'Ubuntu Base failed: {exc}\n')


if __name__ == '__main__':
    main()
