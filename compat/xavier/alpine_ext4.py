#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build an offline, sparse Alpine ext4 root disk for the Xavier shell."""

import argparse
from hashlib import sha256
import io
import os
from pathlib import Path
import runpy
import struct
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True
BUILD = runpy.run_path(str(ROOT / 'compat/alpine/threads/build.py'))
ALPINE = BUILD['FIXTURE']
EXT4 = ALPINE['EXT4']
ARCHIVE, DIGEST = BUILD['ARCHIVES']['aarch64']
DEFAULT_HEADERS = BUILD['HEADERS']
DROPBEAR_PINS = ROOT / 'compat/dropbear/artifacts.sha256'
BOOT_ARGS = 'console=ttyAMA0 root=/dev/vda rootfstype=ext4 rw init=/sbin/init'
EPOCH = 1700000000
INITTAB = (
    b'::sysinit:/bin/sh /usr/local/sbin/xavier-ext4-init\n'
    b'ttyAMA0::wait:-/bin/sh\n'
    b'::wait:/bin/sync\n'
    b'::once:/bin/busybox poweroff -f\n'
)
PROFILE = (
    b"export PS1='keruba-alpine$ ' TERM=dumb LC_ALL=C HISTFILE=/dev/null\n"
    b"printf '\nAlpine Linux %s / %s (ext4 root)\n' \"$(cat /etc/alpine-release)\" \"$(uname -m)\"\n"
    b"echo 'Type exit to shut down.'\n"
)
MARKER = b'keruba-xavier-ext4-persistence-v1\n'
INIT = br'''#!/bin/sh
set -eu
/bin/mount -t proc proc /proc
# execveat passes scripts to /bin/sh as /dev/fd/N. Set this up after
# boot since Linux can mount devtmpfs over the image's /dev directory.
if [ ! -e /dev/fd ] && [ ! -L /dev/fd ]; then
    /bin/ln -s /proc/self/fd /dev/fd
fi
/bin/sh /usr/local/sbin/keruba-resolver || echo 'xavier-ext4: resolver setup failed' >&2
if /bin/mount -t sysfs sysfs /sys; then
    echo 'xavier-ext4: sysfs mounted'
else
    echo 'xavier-ext4: sysfs unavailable'
fi
root_type=$(stat -f -c %t /)
if [ "$root_type" != ef53 ]; then
    echo 'xavier-ext4: root filesystem is not ext4' >&2
    exit 1
fi
stat -f -c 'xavier-ext4: root type=%t (%T)' /
if ! awk '$2 == "/" && $3 == "ext4" && $4 ~ /^rw(,|$)/ { found = 1 } END { exit !found }' /proc/mounts; then
    echo 'xavier-ext4: root is not mounted read-write' >&2
    exit 1
fi
cat /proc/mounts
marker=/var/lib/xavier-ext4-marker
expected=/usr/local/share/xavier-ext4-marker
if [ -e "$marker" ]; then
    if ! cmp -s "$expected" "$marker"; then
        echo 'xavier-ext4: persisted marker mismatch' >&2
        exit 1
    fi
    echo 'xavier-ext4: marker persisted'
else
    cat "$expected" > "$marker"
    /bin/fsync "$marker"
    /bin/sync
    cmp -s "$expected" "$marker"
    echo 'xavier-ext4: marker written and synced'
fi
echo 'xavier-ext4: ready'
'''

FORMAT = r'''set -eu
export E2FSPROGS_FAKE_TIME=1700000000 TZ=UTC LC_ALL=C
tar xf -
mkdir root
tar -xzf archive.tar.gz -C root
test -f root/etc/inittab && test ! -L root/etc/inittab
mkdir -p root/usr/local/bin root/usr/local/sbin root/usr/local/share root/etc/profile.d
tar xf overlay.tar -C root
# Follow lease changes without overwriting a resolver file or dangling link.
if [ ! -e root/etc/resolv.conf ] && [ ! -L root/etc/resolv.conf ]; then
    ln -s /etc/keruba-resolv.conf root/etc/resolv.conf
    touch -h -d @1700000000 root/etc/resolv.conf
fi
find root -type d -exec touch -d @1700000000 {} +
truncate -s "$1" image
mke2fs -q -F -t ext4 -b 4096 -I 256 -N 4096 -m 0 -U "$2" \
    -E "hash_seed=$2,root_owner=0:0,nodiscard,lazy_itable_init=0" \
    -O "$3" -d root image
i=1
while [ "$i" -le 4096 ]; do printf 'testi <%s>\n' "$i"; i=$((i + 1)); done > tests
debugfs -f tests image > allocated 2>/dev/null
awk '/Inode [0-9]+ is marked in use/ {print "set_inode_field <" $2 "> atime 1700000000"; print "set_inode_field <" $2 "> ctime 1700000000"}' allocated > normalize
debugfs -w -f normalize image >/dev/null 2>&1
e2fsck -fn image >&2
tar --sparse -cf - image
'''


def add_file(archive, name, data, mode=0o644):
    info = tarfile.TarInfo(name)
    info.size = len(data)
    info.mode = mode
    info.mtime = EPOCH
    archive.addfile(info, io.BytesIO(data))


def overlay(ethernet, dropbear=()):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode='w') as archive:
        add_file(archive, 'etc/inittab', INITTAB)
        add_file(archive, 'etc/profile.d/keruba.sh', PROFILE)
        add_file(archive, 'usr/local/sbin/xavier-ext4-init', INIT, 0o755)
        add_file(archive, 'usr/local/sbin/keruba-resolver', Path(__file__).with_name('resolver.sh').read_bytes(), 0o755)
        add_file(archive, 'usr/local/share/xavier-ext4-marker', MARKER)
        add_file(archive, 'usr/local/bin/ethernet', ethernet, 0o755)
        for name, payload in dropbear:
            add_file(archive, f'usr/local/bin/{name}', payload, 0o755)
    return data.getvalue()


def dropbear_programs(directory):
    pins = {name: digest for digest, name in
            (line.split() for line in DROPBEAR_PINS.read_text(encoding='ascii').splitlines())}
    for name in ('dropbear', 'dropbearkey'):
        binary = directory / name
        if binary.is_symlink() or not binary.is_file():
            raise ValueError(f'expected a regular executable: {binary}')
        payload = binary.read_bytes()
        if sha256(payload).hexdigest() != pins.get(name):
            raise ValueError(f'{binary} does not match the pinned Dropbear digest')
        yield name, payload


def ethernet_client(work, binary, headers, clang):
    if binary is not None:
        data = binary.expanduser().read_bytes()
    else:
        sys.path.insert(0, str(ROOT / 'scripts'))
        from xavier_alpine import board_probes

        # The common Xavier cross-build also compiles storage-read. The
        # root disk uses only its Ethernet executable.
        programs = board_probes(work / 'board', headers, clang, ethernet=True)
        data = next(item.data for item in programs if item.name == 'usr/local/bin/ethernet')
    if len(data) < 64 or data[:6] != b'\x7fELF\x02\x01' or struct.unpack_from('<H', data, 18)[0] != 183:
        raise ValueError('expected an AArch64 ELF for the Ethernet client')
    return data


def sparse_image(command, payload, image, size):
    digest = sha256()
    zero = bytes(4096)
    with payload.open('rb') as input_file, subprocess.Popen(
        command, stdin=input_file, stdout=subprocess.PIPE,
    ) as proc:
        try:
            with tarfile.open(fileobj=proc.stdout, mode='r|') as stream, image.open('xb') as target:
                member = stream.next()
                if member is None or member.name != 'image' or not member.isfile() or member.size != size:
                    raise ValueError('formatter did not return the expected ext4 image')
                source = stream.extractfile(member)
                while chunk := source.read(len(zero)):
                    digest.update(chunk)
                    if chunk == zero:
                        target.seek(len(chunk), os.SEEK_CUR)
                    else:
                        target.write(chunk)
                target.truncate()
                if target.tell() != size or stream.next() is not None:
                    raise ValueError('incorrect ext4 image payload')
        except BaseException:
            if proc.poll() is None:
                proc.kill()
            raise
        if proc.wait():
            raise RuntimeError('offline ext4 formatter failed')
    return digest.hexdigest()


def create(output, archive, size_mib, binary, headers, clang, *, dropbear_dir=None):
    output = output.expanduser().absolute()
    if output.exists():
        raise FileExistsError(f'output already exists: {output}')
    dropbear = tuple(dropbear_programs(dropbear_dir.expanduser())) if dropbear_dir else ()
    alpine = ALPINE['_verified_archive'](archive, DIGEST)
    with tempfile.TemporaryDirectory(prefix='xavier-alpine-ext4-', dir=output.parent) as folder:
        work = Path(folder)
        ethernet = ethernet_client(work, binary, headers, clang)
        payload = work / 'input.tar'
        with tarfile.open(payload, mode='w') as bundle:
            add_file(bundle, 'archive.tar.gz', alpine)
            add_file(bundle, 'overlay.tar', overlay(ethernet, dropbear))
        size = size_mib * 1024 * 1024
        features = EXT4['NATIVE_MODERN'] + ',has_journal'
        image = work / 'root.ext4'
        command = EXT4['tools'](FORMAT, size, EXT4['UUID'], features)
        digest = sparse_image(command, payload, image, size)
        with image.open('rb') as disk:
            EXT4['_check_generated_geometry'](disk, size_mib, 32768, 1)
        os.link(image, output)
    return digest


def main(argv=None):
    cli = argparse.ArgumentParser(
        description=__doc__,
        epilog='Requires the cached Alpine archive and the pinned offline ext4 Docker image. '
               'Without --ethernet-binary, it also uses the existing cached musl/GCC tools.',
    )
    cli.add_argument('output', type=Path)
    cli.add_argument('--archive', type=Path, default=ARCHIVE)
    cli.add_argument('--size-mib', type=int, choices=(64, 96, 128), default=64)
    cli.add_argument('--ethernet-binary', type=Path, help='use an existing static AArch64 client')
    cli.add_argument('--dropbear-dir', type=Path,
                     help='include the pinned static AArch64 dropbear and dropbearkey executables')
    cli.add_argument('--headers', type=Path, default=DEFAULT_HEADERS)
    cli.add_argument('--clang', default='clang')
    args = cli.parse_args(argv)
    try:
        digest = create(args.output, args.archive, args.size_mib, args.ethernet_binary,
                        args.headers, args.clang, dropbear_dir=args.dropbear_dir)
    except (OSError, RuntimeError, ValueError, StopIteration, tarfile.TarError,
            subprocess.SubprocessError) as error:
        cli.exit(1, f'Xavier Alpine ext4 fixture failed: {error}\n')
    print(f'{digest}  {args.output}')
    print(f'boot arguments: {BOOT_ARGS}')


if __name__ == '__main__':
    main()
