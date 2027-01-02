#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Stage or verify a guarded Xavier root file on Linux ext4."""

import argparse
from contextlib import contextmanager, nullcontext
from dataclasses import dataclass
import fcntl
import hashlib
import os
from pathlib import Path
import stat
import struct
import sys

PAGE = 4096
SECTOR = 512
CHUNK = 1024 * 1024
MAGIC = b"KerubaNVMeRoot01"
GUARD = struct.Struct("<16s16s6Q16s")

# Linux asm-generic FS_IOC_FIEMAP, used by AArch64 and x86-64.
FS_IOC_FIEMAP = 0xC020660B
FIEMAP = struct.Struct("=QQIIII")
EXTENT = struct.Struct("=QQQQQIIII")
FIEMAP_FLAG_SYNC = 1
FIEMAP_EXTENT_LAST = 1
U64_MAX = (1 << 64) - 1


@dataclass(frozen=True)
class Medium:
    label: str
    disk: str
    magic: bytes

    @property
    def partition(self):
        return f"{self.disk}p1"


NVME = Medium("NVMe", "nvme0n1", MAGIC)
EMMC = Medium("eMMC", "mmcblk0", b"KerubaEMMCRoot01")


@dataclass(frozen=True)
class Geometry:
    namespace_sectors: int
    partition_start_lba: int
    partition_sectors: int
    medium: Medium = NVME


@dataclass(frozen=True)
class Root:
    first_lba: int
    blocks: int
    token: bytes
    inner_digest: str
    guard_digest: str


def decimal_file(path):
    text = path.read_bytes().strip()
    if not text.isdigit():
        raise ValueError(f"invalid decimal value in {path}")
    value = int(text)
    if value > U64_MAX:
        raise ValueError(f"out-of-range value in {path}")
    return value


def disk_geometry(device, sysfs=Path("/sys/dev/block"), *, medium=NVME):
    partition = (sysfs / device).resolve(strict=True)
    disk = partition.parent
    if (
        (disk.name, partition.name) != (medium.disk, medium.partition)
        or (partition / "dev").read_bytes().strip() != device.encode("ascii")
        or decimal_file(partition / "partition") != 1
        or decimal_file(disk / "queue/logical_block_size") != SECTOR
    ):
        raise ValueError(f"expected 512-byte logical sectors on {medium.partition}")
    total = decimal_file(disk / "size")
    start = decimal_file(partition / "start")
    count = decimal_file(partition / "size")
    if start == 0 or count == 0 or start + count > total:
        raise ValueError(f"invalid {medium.label} partition geometry")
    return Geometry(total, start, count, medium)


def nvme_geometry(device, sysfs=Path("/sys/dev/block")):
    return disk_geometry(device, sysfs)


def require_ext4_mount(fd, device, proc=Path("/proc/self"), *, medium=NVME):
    info = (proc / "fdinfo" / str(fd)).read_bytes().splitlines()
    mount_ids = [line.split()[1:] for line in info if line.startswith(b"mnt_id:")]
    if len(mount_ids) == 1 and len(mount_ids[0]) == 1:
        for line in (proc / "mountinfo").read_bytes().splitlines():
            left, _, right = line.partition(b" - ")
            fields = left.split()
            if len(fields) >= 3 and fields[0] == mount_ids[0][0]:
                if fields[2] == device.encode("ascii") and right.split()[:1] == [b"ext4"]:
                    return
                break
    raise ValueError(f"file must reside on a mounted ext4 filesystem on {medium.partition}")


def mounted_geometry(fd, *, medium=NVME):
    device = os.fstat(fd).st_dev
    device = f"{os.major(device)}:{os.minor(device)}"
    require_ext4_mount(fd, device, medium=medium)
    return disk_geometry(device, medium=medium)


def extent_lba(fd, geometry, file_size):
    request = bytearray(FIEMAP.size + 2 * EXTENT.size)
    FIEMAP.pack_into(request, 0, 0, U64_MAX, FIEMAP_FLAG_SYNC, 0, 2, 0)
    fcntl.ioctl(fd, FS_IOC_FIEMAP, request, True)
    _, _, _, count, _, _ = FIEMAP.unpack_from(request)
    if count != 1:
        raise ValueError(f"expected a single FIEMAP extent, got {count}")
    logical, physical, length, _, _, flags, _, _, _ = EXTENT.unpack_from(
        request, FIEMAP.size
    )
    if logical != 0 or length != file_size or flags != FIEMAP_EXTENT_LAST:
        raise ValueError("FIEMAP extent is incomplete or has unsupported flags")
    first = geometry.partition_start_lba + physical // SECTOR
    if (
        physical == 0
        or physical % PAGE
        or first % (PAGE // SECTOR)
        or physical // SECTOR + length // SECTOR > geometry.partition_sectors
    ):
        raise ValueError("FIEMAP extent crosses the partition or lacks 4 KiB alignment")
    return first


def read_exact(fd, length, offset):
    data = bytearray()
    while len(data) < length:
        chunk = os.pread(fd, length - len(data), offset + len(data))
        if not chunk:
            raise ValueError("unexpected end of file")
        data.extend(chunk)
    return data


def write_all(fd, data, offset):
    remaining = memoryview(data)
    while remaining:
        written = os.pwrite(fd, remaining, offset)
        if written == 0:
            raise OSError("short write")
        remaining = remaining[written:]
        offset += written


def filesystem_uuid(fd, offset, size):
    if size < PAGE or size % PAGE:
        raise ValueError("image size must be a positive multiple of 4096 bytes")
    superblock = read_exact(fd, 1024, offset + 1024)
    low, = struct.unpack_from("<I", superblock, 4)
    high, = struct.unpack_from("<I", superblock, 0x150)
    log_block_size, = struct.unpack_from("<I", superblock, 24)
    if superblock[56:58] != b"\x53\xef" or log_block_size != 2:
        raise ValueError("expected an ext4 image with 4 KiB blocks")
    if ((high << 32) | low) != size // PAGE:
        raise ValueError("ext4 block count does not match the image size")
    return bytes(superblock[104:120])


def guard_page(geometry, first, blocks, token, uuid, index):
    data = GUARD.pack(
        geometry.medium.magic, token, geometry.namespace_sectors, geometry.partition_start_lba,
        geometry.partition_sectors, first, blocks, index, uuid,
    )
    return data.ljust(PAGE, b"\0")


def transfer(source, offset, size, destination=None, dest_offset=0):
    digest = hashlib.sha256()
    for pos in range(0, size, CHUNK):
        data = read_exact(source, min(CHUNK, size - pos), offset + pos)
        digest.update(data)
        if destination is not None:
            write_all(destination, data, dest_offset + pos)
    return digest.hexdigest()


def version(fd, *, private=False):
    info = os.fstat(fd)
    if not stat.S_ISREG(info.st_mode):
        raise ValueError("expected a regular file")
    if private and (
        info.st_nlink != 1 or stat.S_IMODE(info.st_mode) != 0o600 or info.st_uid != os.geteuid()
    ):
        raise ValueError("staged file must be owned by the caller with mode 0600 and one link")
    return (info.st_size, info.st_dev, info.st_ino, info.st_mtime_ns, info.st_ctime_ns)


@contextmanager
def read_regular(path):
    # O_PATH inspects the file without opening a raw device or FIFO for I/O.
    leaf = os.open(path, os.O_PATH | os.O_NOFOLLOW | os.O_CLOEXEC)
    try:
        info = os.fstat(leaf)
        if not stat.S_ISREG(info.st_mode):
            raise ValueError(f"expected a regular file: {path}")
        # Preserve access timestamps as well as file contents.
        fd = os.open(f"/proc/self/fd/{leaf}", os.O_RDONLY | os.O_CLOEXEC | os.O_NOATIME)
        try:
            yield fd
        finally:
            os.close(fd)
    finally:
        os.close(leaf)


@contextmanager
def new_regular(path, *, stage=False, medium=NVME):
    path = Path(path)
    directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    try:
        geometry = mounted_geometry(directory, medium=medium) if stage else None
        fd = os.open(
            path.name, os.O_CREAT | os.O_EXCL | os.O_RDWR | os.O_NOFOLLOW | os.O_CLOEXEC,
            0o600, dir_fd=directory,
        )
        try:
            os.fchmod(fd, 0o600)
            yield fd, geometry
            os.fsync(fd)
            os.fsync(directory)
        except (OSError, ValueError) as error:
            raise ValueError(f"{error}; newly created file retained at {path}") from error
        finally:
            os.close(fd)
    finally:
        os.close(directory)


def verify(fd, geometry, extract=None):
    snapshot = version(fd, private=True)
    file_size = snapshot[0]
    size = file_size - 2 * PAGE
    uuid = filesystem_uuid(fd, PAGE, size)
    first = extent_lba(fd, geometry, file_size)
    blocks = size // PAGE
    head = read_exact(fd, PAGE, 0)
    tail = read_exact(fd, PAGE, file_size - PAGE)
    token = bytes(head[16:32])
    if head != guard_page(geometry, first, blocks, token, uuid, 0) or tail != guard_page(
        geometry, first, blocks, token, uuid, 1
    ):
        raise ValueError("root guards do not match the current extent, partition, and image UUID")

    output = new_regular(extract) if extract is not None else nullcontext((None, None))
    with output as (destination, _):
        inner_digest = transfer(fd, PAGE, size, destination)
        if extent_lba(fd, geometry, file_size) != first or version(fd, private=True) != snapshot:
            raise ValueError("staged file changed during verification")

    guard_digest = hashlib.sha256(head + tail).hexdigest()
    return Root(first, blocks, token, inner_digest, guard_digest)


def create(image, dest, *, medium=NVME):
    with read_regular(image) as source:
        snapshot = version(source)
        size = snapshot[0]
        uuid = filesystem_uuid(source, 0, size)
        file_size = size + 2 * PAGE
        blocks = size // PAGE
        with new_regular(dest, stage=True, medium=medium) as (fd, geometry):
            # Ask ext4 for the entire run before the first write. FIEMAP is
            # still authoritative after the allocation has been filled.
            if hasattr(os, "posix_fallocate"):
                os.posix_fallocate(fd, 0, file_size)
            write_all(fd, bytes(PAGE), 0)
            inner_digest = transfer(source, 0, size, fd, PAGE)
            write_all(fd, bytes(PAGE), file_size - PAGE)
            if version(source) != snapshot:
                raise ValueError("source image changed during the copy")
            os.fsync(fd)
            first = extent_lba(fd, geometry, file_size)
            token = os.urandom(16)
            for index, offset in enumerate((0, file_size - PAGE)):
                write_all(fd, guard_page(geometry, first, blocks, token, uuid, index), offset)
            os.fsync(fd)
            if mounted_geometry(fd, medium=medium) != geometry:
                raise ValueError("partition geometry changed during staging")
            result = verify(fd, geometry)
            if (result.first_lba, result.token, result.inner_digest) != (first, token, inner_digest):
                raise ValueError("placement, guards, or copied data changed after staging")
    return result


def check(dest, extract, *, medium=NVME):
    with read_regular(dest) as fd:
        geometry = mounted_geometry(fd, medium=medium)
        os.fsync(fd)
        return verify(fd, geometry, extract)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--emmc", action="store_true",
                        help="use mmcblk0p1 (default nvme0n1p1)")
    commands = parser.add_subparsers(dest="command", required=True)
    staging = commands.add_parser("create", help="stage an image in a new guarded file")
    staging.add_argument("image", metavar="IMAGE")
    staging.add_argument("dest", metavar="DEST")
    checking = commands.add_parser("check", help="verify a staged file and its physical extent")
    checking.add_argument("dest", metavar="DEST")
    checking.add_argument("--extract", metavar="NEW")
    args = parser.parse_args(argv)
    medium = EMMC if args.emmc else NVME
    try:
        if not sys.platform.startswith("linux"):
            raise ValueError("this command requires Linux")
        if args.command == "create":
            result = create(args.image, args.dest, medium=medium)
        else:
            result = check(args.dest, args.extract, medium=medium)
    except (OSError, ValueError) as error:
        parser.exit(1, f"root_file: {error}\n")
    print(f"keruba.{medium.label.lower()}={result.first_lba}:{result.blocks}:{result.token.hex()}")
    print(f"inner_sha256={result.inner_digest}")
    print(f"guard_sha256={result.guard_digest}")


if __name__ == "__main__":
    main()
