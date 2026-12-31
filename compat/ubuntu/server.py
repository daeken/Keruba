#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build an offline ext4 fixture for Ubuntu Server's AArch64 systemd."""
import argparse
import hashlib
from io import BytesIO
import os
from pathlib import Path, PurePosixPath
import runpy
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request


HERE = Path(__file__).resolve().parent
EXT4 = runpy.run_path(str(HERE.parent / 'ext4/fixture.py'))
ARCHIVE = Path('~/keruba-oracle/ubuntu/aarch64/ubuntu-26.04-server-cloudimg-arm64-root.tar.xz').expanduser()
URL = 'https://cloud-images.ubuntu.com/releases/resolute/release-20261212/' + ARCHIVE.name
SHA256 = 'ba571e764a704e8b51ae92fddb5e1d9646884f07a563abda78b90ec5f3e3d335'
DISK_SHA = '176829d3da15fb1eb5d07dc59f3fb7b26c688c79ae3a4cab294f376b3f256c65'
UUID = 'da844161-a28f-475e-9b26-2d10d2602404'
SIZE_MIB = 256
INODES = 8192
EPOCH = 1700000000

FILES = '''
bin boot dev etc/default/locale etc/hostname etc/hosts
etc/localtime etc/machine-id etc/nsswitch.conf etc/os-release etc/passwd etc/group
etc/systemd/journald.conf etc/systemd/system etc/issue home lib media mnt opt proc root run sbin srv
sys tmp var/cache var/lib var/log var/tmp
usr/bin/bash usr/bin/dash usr/bin/sh usr/bin/cat usr/bin/coreutils usr/bin/id
usr/bin/uname usr/bin/getconf usr/bin/journalctl usr/bin/systemctl
usr/bin/systemd-tmpfiles usr/bin/mount usr/bin/umount usr/bin/true usr/bin/gnutrue
usr/lib/cargo/bin/coreutils/cat usr/lib/cargo/bin/coreutils/id
usr/lib/cargo/bin/coreutils/uname usr/lib/ld-linux-aarch64.so.1 usr/lib/os-release
usr/lib/aarch64-linux-gnu/systemd/libsystemd-core-259.so
usr/lib/aarch64-linux-gnu/systemd/libsystemd-shared-259.so
usr/lib/aarch64-linux-gnu/libdw-0.194.so usr/lib/aarch64-linux-gnu/libelf-0.194.so
usr/lib/systemd/systemd usr/lib/systemd/systemd-executor
usr/lib/systemd/systemd-journald usr/lib/systemd/systemd-shutdown
usr/lib/systemd/systemd-remount-fs
usr/lib/systemd/system-generators/systemd-fstab-generator
usr/lib/tmpfiles.d/journal-nocow.conf usr/lib/tmpfiles.d/systemd.conf
usr/lib/tmpfiles.d/tmp.conf usr/lib/tmpfiles.d/var.conf
usr/local/bin usr/sbin/init usr/sbin/poweroff usr/share/zoneinfo/Etc/UTC
'''.split()

UNITS = '''
basic.target sysinit.target local-fs-pre.target local-fs.target swap.target
sockets.target timers.target paths.target slices.target tmp.mount syslog.socket
systemd-journald.service systemd-journald.service.d/nice.conf
systemd-journald.socket systemd-journald-dev-log.socket systemd-journald-audit.socket
systemd-journal-flush.service systemd-machine-id-commit.service
systemd-remount-fs.service
systemd-tmpfiles-setup.service systemd-tmpfiles-setup-dev.service
systemd-tmpfiles-setup-dev-early.service
final.target poweroff.target systemd-poweroff.service umount.target shutdown.target
local-fs.target.wants/tmp.mount
sockets.target.wants/systemd-journald-dev-log.socket
sockets.target.wants/systemd-journald.socket
sysinit.target.wants/systemd-journald.service
sysinit.target.wants/systemd-journal-flush.service
sysinit.target.wants/systemd-machine-id-commit.service
sysinit.target.wants/systemd-tmpfiles-setup-dev-early.service
sysinit.target.wants/systemd-tmpfiles-setup-dev.service
sysinit.target.wants/systemd-tmpfiles-setup.service
'''.split()

LIB_DIR = 'usr/lib/aarch64-linux-gnu'
# Shared libraries needed by PID 1, the selected services, and Ubuntu utilities.
LIBRARIES = '''
ld-linux-aarch64.so libc.so libm.so libdl.so libpthread.so librt.so libresolv.so
libnss_files.so libnss_systemd.so libanl.so libcrypt.so libz.so libzstd.so liblz4.so
liblzma.so libcrypto.so libssl.so libcap.so libcap-ng.so libseccomp.so libselinux.so
libpcre2-8.so libmount.so libblkid.so libuuid.so libpam.so libaudit.so libacl.so
libattr.so libgcrypt.so libgpg-error.so libkmod.so libapparmor.so libbpf.so libelf.so
libsystemd.so libudev.so libgcc_s.so libstdc++.so libdw.so libbz2.so libjson-c.so
libfido2.so libcbor.so libtinfo.so libsmartcols.so libxxhash.so
'''.split()

_CREATE = r'''set -eu
export E2FSPROGS_FAKE_TIME="$1" LC_ALL=C TZ=UTC
mkdir root
tar -xf - -C root --numeric-owner --same-owner --same-permissions
test "$(find root -mindepth 1 -printf . | wc -c)" -lt "$3"
find root -type d -exec touch -d "@$1" {} +
truncate -s "$2" image
mke2fs -q -F -t ext4 -b 4096 -I 256 -N "$3" -m 0 -U "$4" \
  -E "hash_seed=$4,root_owner=0:0,nodiscard,lazy_itable_init=0,lazy_journal_init=0" \
  -O "$5" -d root image
# mke2fs copies atime and ctime from staging. Normalize the allocated inodes.
seq "$3" | awk '{print "testi <" $1 ">"}' > tests
debugfs -f tests image > allocated 2>/dev/null
awk -v epoch="$1" '/Inode [0-9]+ is marked in use/ {
    print "set_inode_field <" $2 "> atime " epoch
    print "set_inode_field <" $2 "> ctime " epoch
}' allocated > normalize
debugfs -w -f normalize image >/dev/null 2>&1
e2fsck -fn image >&2
'''


def _selected_paths(files=FILES, lib_dir=LIB_DIR):
    files = {*files, *(f'usr/lib/systemd/system/{name}' for name in UNITS), lib_dir}
    parents = {str(parent) for file in files for parent in PurePosixPath(file).parents}
    return files | (parents - {'.'})


def _library(path, lib_dir=LIB_DIR, libraries=LIBRARIES):
    directory, _, name = path.rpartition('/')
    return directory == lib_dir and any(name.startswith(stem + '.') for stem in libraries)


def _add_file(archive, name, data, mode):
    info = tarfile.TarInfo(name)
    info.mode, info.size, info.mtime = mode, len(data), EPOCH
    archive.addfile(info, BytesIO(data))


def _payload(source, payload, *, files=FILES, lib_dir=LIB_DIR, libraries=LIBRARIES,
             machine=b'aarch64'):
    expected = _selected_paths(files, lib_dir)
    seen = set()
    with tarfile.open(fileobj=source, mode='r|xz') as ubuntu, tarfile.open(fileobj=payload, mode='w') as result:
        for member in ubuntu:
            if member.name in expected or _library(member.name, lib_dir, libraries):
                if member.name in seen:
                    raise ValueError(f'duplicate Ubuntu archive entry: {member.name}')
                if not (member.isdir() or member.isfile() or member.issym() or member.islnk()):
                    raise ValueError(f'unsupported Ubuntu fixture inode: {member.name}')
                seen.add(member.name)
                result.addfile(member, ubuntu.extractfile(member) if member.isfile() else None)
        if missing := expected - seen:
            raise ValueError('missing Ubuntu archive entries: ' + ', '.join(sorted(missing)))
        # The test boots directly from this raw disk and requires no EFI or cloud mount.
        _add_file(result, 'etc/fstab', b'/dev/vda / ext4 defaults 0 0\n', 0o644)
        for suffix in ('target', 'service'):
            name = f'keruba-ubuntu-probe.{suffix}'
            _add_file(result, 'etc/systemd/system/' + name, (HERE / name).read_bytes(), 0o644)
        default = tarfile.TarInfo('etc/systemd/system/default.target')
        default.type, default.linkname = tarfile.SYMTYPE, 'keruba-ubuntu-probe.target'
        default.mtime = EPOCH
        result.addfile(default)
        probe = (HERE / 'keruba-ubuntu-probe.sh').read_bytes().replace(
            b'test "$machine" = aarch64\n', b'test "$machine" = ' + machine + b'\n')
        _add_file(result, 'usr/local/bin/keruba-ubuntu-probe', probe, 0o755)
    payload.seek(0)


def _verify(source, dest=None, *, expected=SHA256, label='Ubuntu Server'):
    checksum = hashlib.sha256()
    while chunk := source.read(1 << 20):
        checksum.update(chunk)
        if dest is not None:
            dest.write(chunk)
    actual = checksum.hexdigest()
    if actual != expected:
        raise ValueError(f'{label} archive SHA-256 mismatch: expected {expected}, got {actual}')
    return actual


def fetch(output=ARCHIVE):
    """Publish a complete verified file and leave any existing cache alone."""
    return _fetch(output, URL, SHA256)


def _fetch(output, url, sha256, *, label='Ubuntu Server'):
    output = Path(output).expanduser()
    if output.exists():
        with output.open('rb') as source:
            return _verify(source, expected=sha256, label=label)
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=output.parent) as target:
        with urllib.request.urlopen(url, timeout=120) as response:
            digest = _verify(response, target, expected=sha256, label=label)
        target.flush()
        os.link(target.name, output)
    return digest


def create(output, archive=ARCHIVE):
    """Create a new fixture from the pinned archive and return its image SHA-256."""
    output = Path(output).expanduser()
    if output.exists() or output.is_symlink():
        raise FileExistsError(output)
    with (tempfile.TemporaryFile(dir=output.parent) as payload,
          tempfile.NamedTemporaryFile(dir=output.parent) as image):
        with Path(archive).expanduser().open('rb') as source:
            _verify(source)
            source.seek(0)
            _payload(source, payload)
        features = EXT4['NATIVE_MODERN'] + ',has_journal'
        command = EXT4['tools'](_CREATE + 'cat image\n', EPOCH, SIZE_MIB << 20,
                                INODES, UUID, features)
        proc = subprocess.run(command, stdin=payload, stdout=image, stderr=subprocess.PIPE)
        if proc.returncode:
            raise RuntimeError('formatter failed:\n' + proc.stderr.decode(errors='replace'))
        image.flush()
        EXT4['_check_generated_geometry'](image, SIZE_MIB, 32768, 2)
        image.seek(1024)
        if int.from_bytes(image.read(4), 'little') != INODES:
            raise RuntimeError('formatter changed the requested inode count')
        image.seek(1024 + 0x5c)
        if not int.from_bytes(image.read(4), 'little') & 0x4:
            raise RuntimeError('formatter did not create an ext4 journal')
        EXT4['check'](image.name)
        image.seek(0)
        digest = hashlib.sha256()
        zero = bytes(1024 * 1024)
        with tempfile.NamedTemporaryFile(dir=output.parent) as target:
            while chunk := image.read(len(zero)):
                digest.update(chunk)
                if chunk == zero:
                    target.seek(len(chunk), 1)
                else:
                    target.write(chunk)
            target.truncate()
            target.flush()
            os.link(target.name, output)
    return digest.hexdigest()


def prepare_disk(output, source=None):
    """Only boot a private initial copy of the journaled image."""
    if source is None:
        digest = create(output)
    else:
        with Path(source).expanduser().open('rb') as original, output.open('xb') as target:
            shutil.copyfileobj(original, target)
        with output.open('rb') as disk:
            checksum = hashlib.sha256()
            while chunk := disk.read(1 << 20):
                checksum.update(chunk)
            digest = checksum.hexdigest()
    if digest != DISK_SHA:
        raise ValueError(f'expected a pristine Ubuntu Server disk, got SHA-256 {digest}')
    return digest


def command(console, qemu, kernel, disk, cpus, debug=False):
    argv = console['command'](qemu, kernel, disk, cpus)
    options = ' systemd.log_target=console systemd.show_status=yes systemd.log_color=no'
    if debug:
        options += ' systemd.log_level=debug'
    argv[argv.index('-append') + 1] += options
    return argv


def run(args):
    console = runpy.run_path(str(HERE / 'console.py'))
    qemu = console['qemu_binary'](args.qemu)
    kernel = console['linux_image']() if args.linux else console['keruba_image'](args.kernel)
    scratch = HERE.parents[1] / 'target/integration'
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=scratch) as staging:
        disk = Path(staging) / 'root.img'
        prepare_disk(disk, args.disk)
        cmd = command(console, qemu, kernel, disk, args.cpus, args.debug)
        subprocess.run(cmd, stdin=subprocess.DEVNULL, timeout=args.timeout, check=True)
        EXT4['check'](disk)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    download = sub.add_parser('fetch', help='fetch or verify the pinned cloud root archive')
    download.add_argument('output', type=Path, nargs='?', default=ARCHIVE)
    build = sub.add_parser('create', help='build the offline systemd fixture')
    build.add_argument('output', type=Path)
    build.add_argument('--archive', type=Path, default=ARCHIVE)
    boot = sub.add_parser('run', help='boot a temporary disk and check its filesystem after shutdown')
    boot.add_argument('--disk', type=Path, help='copy an existing pristine fixture')
    images = boot.add_mutually_exclusive_group()
    images.add_argument('--kernel', type=Path, help='prebuilt network-enabled large-root Keruba Image')
    images.add_argument('--linux', action='store_true', help='boot the pinned Linux reference')
    boot.add_argument('--cpus', type=int, choices=(1, 4), default=1)
    boot.add_argument('--qemu', default='qemu-system-aarch64')
    boot.add_argument('--debug', action='store_true', help='show systemd debug messages')
    boot.add_argument('--timeout', type=int, default=240, help='maximum runtime in seconds')
    args = parser.parse_args(argv)
    try:
        if args.command == 'run':
            run(args)
        elif args.command == 'fetch':
            print(fetch(args.output))
        else:
            print(create(args.output, args.archive))
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError, tarfile.TarError) as error:
        parser.exit(1, f'Ubuntu Server fixture failed: {error}\n')


if __name__ == '__main__':
    main()
