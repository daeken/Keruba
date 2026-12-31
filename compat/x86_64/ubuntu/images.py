#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build and check pinned Ubuntu 26.04.1 LTS x86-64 ext4 fixtures offline."""
import argparse
from dataclasses import dataclass
from functools import partial
import os
from pathlib import Path
import platform
import runpy
import struct
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
UBUNTU = HERE.parents[1] / 'ubuntu'
WORK = HERE.parents[2] / 'target/integration/amd64-ubuntu'
BASE = runpy.run_path(str(UBUNTU / 'base.py'))
CLOUD = runpy.run_path(str(UBUNTU / 'cloud.py'))
SERVER = CLOUD['SERVER']
EXT4 = CLOUD['EXT4']
X86 = EXT4['X86']
BUSYBOX = X86['GUESTBIN'] / 'busybox'
BUSYBOX_SHA256 = X86['BUSYBOX_SHA']
# Bookworm-slim 20261123, the same build date as the Arm fixture formatter.
# Both manifests contain e2fsprogs 1.47.0.
CONTAINERS = {
    'aarch64': EXT4['CONTAINER'],
    'arm64': EXT4['CONTAINER'],
    'x86_64': 'debian@sha256:311f7a192fd9a92b165a86b32fa3aae9005b11849bfb1db2d4fd784559ee464f',
}

BASE_ARCHIVE = WORK / 'ubuntu-base-26.04.1-base-amd64.tar.gz'
BASE_URL = 'https://cdimage.ubuntu.com/ubuntu-base/releases/26.04/release/' + BASE_ARCHIVE.name
BASE_SHA256 = 'a496a960472ce474a59590b8987d3a1135d3cbef1991f3b1abe8cacfea8bf85a'
CLOUD_ARCHIVE = WORK / 'ubuntu-26.04-server-cloudimg-amd64-root.tar.xz'
CLOUD_URL = 'https://cloud-images.ubuntu.com/releases/resolute/release-20261212/' + CLOUD_ARCHIVE.name
CLOUD_SHA256 = '38f3416bfa1a1d806598cf1185752eaaa8d862a0838cc2ef4eb59fb77272ed63'
CLOUD_ENTRIES = 54640  # Archive entries minus nine devices, plus two console units.
CLOUD_ATTRIBUTES = tuple(
    (path.replace('aarch64-linux-gnu', 'x86_64-linux-gnu'), key)
    for path, key in CLOUD['_ATTRIBUTES']
) + (('var/lib/tpm2-tss/system/keystore', 'system.posix_acl_default'),)

# Ubuntu's AMD64 loader lives under lib64. The symlink's target is in the
# multiarch directory and is included with the shared-library selection.
LIB_DIR = 'usr/lib/x86_64-linux-gnu'
SERVER_FILES = tuple(
    path.replace(SERVER['LIB_DIR'], LIB_DIR)
    for path in SERVER['FILES'] if path != 'usr/lib/ld-linux-aarch64.so.1'
) + ('lib64', 'usr/lib64', 'usr/lib64/ld-linux-x86-64.so.2')
SERVER_LIBRARIES = tuple(
    'ld-linux-x86-64.so' if stem == 'ld-linux-aarch64.so' else stem
    for stem in SERVER['LIBRARIES']
)


@dataclass(frozen=True)
class Image:
    archive: Path
    url: str
    sha256: str
    disk_sha256: str
    size_mib: int
    inodes: int
    uuid: str
    label: str = ''
    backup_groups: tuple[int, ...] = (1,)


PROFILES = {
    'base': Image(BASE_ARCHIVE, BASE_URL, BASE_SHA256,
                  'e6d0906574cce45d7e29fba7cceb74bc287338c2a81df258cdd4132889a9068e',
                  256, 8192, 'f292ffe0-7356-4a70-9b37-ed3cbd62ba04'),
    'cloud': Image(CLOUD_ARCHIVE, CLOUD_URL, CLOUD_SHA256,
                   '69f1c352f307fd0738bd0bde4f6d0575e2735d5aa1ac53d24fdb43f363aa4560',
                   2048, 65536, 'b099d716-edf1-49c1-b2a9-dae0cfbbd413', CLOUD['LABEL'],
                   (1, 3, 5, 7, 9)),
    'server': Image(CLOUD_ARCHIVE, CLOUD_URL, CLOUD_SHA256,
                    'b5c1766dc4c712f5f72302e7ffeb5eea7aad09af93704c515235c3c88e58c70d',
                    256, 8192, 'd313511a-97ab-4d68-8993-7d21de7108e5'),
    'console': Image(CLOUD_ARCHIVE, CLOUD_URL, CLOUD_SHA256,
                     'de939ac1a8cbcd058d17ce85c38bd3f5bbb705c6de1326b12f455cca9e287fc8',
                     256, 8192, '88e8bc5b-56ef-403f-b655-ab477ea65ba8'),
}


def _container():
    host = platform.machine().lower()
    try:
        return CONTAINERS[host]
    except KeyError:
        raise ValueError(f'no pinned Ubuntu formatter for {host}') from None


def fetch(profile, output=None):
    """Fetch or verify the official archive, using the checkout volume by default."""
    config = PROFILES[profile]
    if profile == 'console':
        fetch('base')
    label = 'Ubuntu Base' if profile == 'base' else 'Ubuntu Server'
    return SERVER['_fetch'](config.archive if output is None else output, config.url,
                            config.sha256, label=label)


def _check(config, image, *, native=False):
    image = Path(image).expanduser()
    if image.stat().st_size != config.size_mib << 20:
        raise ValueError('unexpected Ubuntu root image size')
    return CLOUD['check'](image, size_mib=config.size_mib, inodes=config.inodes, label=config.label,
                          native=native, container=None if native else _container())


def check(profile, image):
    """Run read-only e2fsck on a pristine or cleanly shut down root image."""
    return _check(PROFILES[profile], image, native=sys.platform == 'linux')


def _small_root(work, script, *args, **stream):
    image = work / 'root.img'
    image.touch(mode=0o600, exist_ok=False)
    bind = CLOUD['_bind'](work, '/out', writable=True)
    command = CLOUD['_container'](
        bind, 'cd /stage || exit 1\n' + script + 'cp --sparse=always image /out/root.img\n',
        *args, stage_mib=512, container=_container())
    result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, **stream)
    if result.returncode:
        raise RuntimeError('Ubuntu formatter failed:\n' + result.stdout.decode(errors='replace'))
    return image


def _build(profile, work, config, archive, busybox, base_archive):
    size = config.size_mib << 20
    if profile == 'base':
        payload = BASE['_payload'](archive, busybox, archive_sha=config.sha256,
                                   busybox_sha=BUSYBOX_SHA256, tty=b'ttyS0')
        script = BASE['_POPULATE_ROOT'] + BASE['_BOOTSTRAP'] + BASE['_FORMAT_TO_FILE']
        return _small_root(work, script, size, config.inodes, config.uuid, input=payload)
    if profile == 'console':
        systemd = runpy.run_path(str(UBUNTU / 'systemd_console.py'))
        overlay = partial(systemd['_overlay'], files=SERVER_FILES, lib_dir=LIB_DIR,
                          libraries=SERVER_LIBRARIES)
        script = BASE['_POPULATE_ROOT'] + systemd['_OVERLAY_ROOT'] + BASE['_FORMAT_TO_FILE']
        with tempfile.TemporaryFile(dir=work) as payload:
            systemd['_payload'](payload, base_archive, archive, work, base_sha=BASE_SHA256,
                                server_sha=config.sha256, overlay_builder=overlay)
            return _small_root(work, script, size, config.inodes, config.uuid, stdin=payload)

    with Path(archive).expanduser().open('rb') as source:
        SERVER['_verify'](source, expected=config.sha256)
        source.seek(0)
        if profile == 'cloud':
            return CLOUD['_format'](source, work, size_mib=config.size_mib, inodes=config.inodes,
                                    uuid=config.uuid, label=config.label, attributes=CLOUD_ATTRIBUTES,
                                    entries=CLOUD_ENTRIES, container=_container(),
                                    format_in_tmpfs=sys.platform == 'darwin')
        features = EXT4['NATIVE_MODERN'] + ',has_journal'
        with tempfile.TemporaryFile(dir=work) as payload:
            SERVER['_payload'](source, payload, files=SERVER_FILES, lib_dir=LIB_DIR,
                               libraries=SERVER_LIBRARIES, machine=b'x86_64')
            return _small_root(work, SERVER['_CREATE'], SERVER['EPOCH'], size, config.inodes,
                               config.uuid, features, stdin=payload)


def _superblock_checksum(payload):
    """Compute the ext4 superblock CRC32C, with a seed of all ones."""
    checksum = 0xffffffff
    for byte in payload:
        checksum ^= byte
        for _ in range(8):
            checksum = (checksum >> 1) ^ (0x82f63b78 if checksum & 1 else 0)
    return checksum


def _normalize_directory_hash(config, image):
    # e2fsprogs chooses the hash flag from the formatter compiler's char
    # signedness. Match the unsigned setting on both hosts, including backups.
    bytes_per_group = CLOUD['BLOCKS_PER_GROUP'] * 4096
    offsets = (1024, *(group * bytes_per_group for group in config.backup_groups))
    with image.open('r+b') as disk:
        for offset in offsets:
            disk.seek(offset)
            superblock = bytearray(disk.read(1024))
            if len(superblock) != 1024 or superblock[0x38:0x3a] != b'\x53\xef':
                raise ValueError(f'missing ext4 superblock at byte {offset}')
            checksum, = struct.unpack_from('<I', superblock, 1020)
            if _superblock_checksum(superblock[:1020]) != checksum:
                raise ValueError(f'invalid ext4 superblock checksum at byte {offset}')
            flags, = struct.unpack_from('<I', superblock, 0x160)
            if flags == 2:
                continue
            if flags != 1:
                raise ValueError(f'unexpected ext4 superblock flags {flags:#x} at byte {offset}')
            struct.pack_into('<I', superblock, 0x160, 2)
            struct.pack_into('<I', superblock, 1020, _superblock_checksum(superblock[:1020]))
            disk.seek(offset)
            disk.write(superblock)


def _publish(config, image, output):
    digest = CLOUD['sha'](image)
    if digest != config.disk_sha256:
        raise ValueError(f'expected pristine image SHA-256 {config.disk_sha256}, got {digest}')
    os.link(image, output)
    return digest


def create(profile, output, archive=None, *, busybox=None, base_archive=BASE_ARCHIVE):
    """Build a pristine image on the destination volume from verified local inputs."""
    config = PROFILES[profile]
    output = Path(output).expanduser().absolute()
    CLOUD['_unchanged_output'](output)
    with tempfile.TemporaryDirectory(prefix='keruba-ubuntu-amd64-', dir=output.parent) as folder:
        image = _build(profile, Path(folder), config,
                       config.archive if archive is None else archive,
                       BUSYBOX if busybox is None else busybox, base_archive)
        _normalize_directory_hash(config, image)
        _check(config, image)
        return _publish(config, image, output)


def prepare_disk(profile, output, source=None):
    """Create a new copy from the pinned local archive or a pristine image."""
    if source is None:
        return create(profile, output)
    config = PROFILES[profile]
    output = Path(output).expanduser().absolute()
    CLOUD['_unchanged_output'](output)
    source = Path(source).expanduser().resolve(strict=True)
    if source.stat().st_size != config.size_mib << 20:
        raise ValueError('unexpected pristine Ubuntu image size')
    with tempfile.TemporaryDirectory(prefix='keruba-ubuntu-amd64-', dir=output.parent) as folder:
        image = Path(folder) / 'root.img'
        CLOUD['_copy_file'](source, image)
        return _publish(config, image, output)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest='action', required=True)
    download = actions.add_parser('fetch', help='download or verify an official Ubuntu archive')
    build = actions.add_parser('create', help='format an ext4 image from verified local inputs')
    verify = actions.add_parser('check', help='run read-only e2fsck on a root image')
    for action in (download, build, verify):
        action.add_argument('profile', choices=tuple(PROFILES))
    download.add_argument('output', type=Path, nargs='?')
    build.add_argument('output', type=Path)
    build.add_argument('--archive', type=Path)
    build.add_argument('--busybox', type=Path, help='pinned x86-64 BusyBox for the base image')
    build.add_argument('--base-archive', type=Path, help='Ubuntu Base input for the console image')
    verify.add_argument('image', type=Path)
    args = parser.parse_args(argv)
    try:
        if args.action == 'fetch':
            print(fetch(args.profile, args.output), args.output or PROFILES[args.profile].archive)
        elif args.action == 'create':
            if args.busybox is not None and args.profile != 'base':
                build.error('--busybox applies to the base image')
            if args.base_archive is not None and args.profile != 'console':
                build.error('--base-archive applies to the console image')
            print(create(args.profile, args.output, args.archive, busybox=args.busybox,
                         base_archive=args.base_archive or BASE_ARCHIVE), args.output)
        else:
            print(check(args.profile, args.image), end='')
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Ubuntu x86-64 image failed: {exc}\n')


if __name__ == '__main__':
    main()
