# SPDX-License-Identifier: MIT
"""Synthetic tests for Xavier root staging. No real block devices are opened."""

from contextlib import contextmanager, ExitStack, redirect_stdout
import hashlib
import io
import os
from pathlib import Path
from shutil import copytree
import struct
import tempfile
import unittest
from unittest.mock import patch

import root_file as root

GEOMETRY = root.Geometry(1 << 34, 2048, 1 << 33)
PHYSICAL = 4096 * 12345
FIRST = GEOMETRY.partition_start_lba + PHYSICAL // root.SECTOR
UUID = bytes.fromhex("11111111222243338444555555555555")
TOKEN = bytes(range(16))


def fixture_image(size):
    data = bytearray(b"\xa7" * size)
    struct.pack_into("<I", data, 1024 + 4, size // root.PAGE)
    struct.pack_into("<I", data, 1024 + 0x150, 0)
    struct.pack_into("<I", data, 1024 + 24, 2)
    data[1080:1082] = b"\x53\xef"
    data[1128:1144] = UUID
    return data


def mock_fiemap(fd, request, buf, mutate, *, count=1, logical=0,
                physical=PHYSICAL, size=None, flags=root.FIEMAP_EXTENT_LAST):
    assert request == 0xC020660B and mutate
    assert struct.unpack_from("=QQIIII", buf) == (0, (1 << 64) - 1, 1, 0, 2, 0)
    assert len(buf) == 32 + 2 * 56
    struct.pack_into("=I", buf, 20, count)
    struct.pack_into(
        "=QQQQQIIII", buf, 32, logical, physical,
        os.fstat(fd).st_size if size is None else size, 0, 0, flags, 0, 0, 0,
    )
    return 0


@contextmanager
def plain_regular(path):
    # The real boot helper uses Linux O_PATH and /proc for a race-free open.
    # This stand-in exposes only ordinary files created inside these fixtures.
    with open(path, "rb") as file:
        yield file.fileno()


class RootFileTests(unittest.TestCase):
    def test_mount_and_namespace_geometry(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            dev = base / "dev"
            namespace = base / "devices" / "nvme0n1"
            partition = namespace / "nvme0n1p1"
            proc = base / "proc"
            (proc / "fdinfo").mkdir(parents=True)
            (namespace / "queue").mkdir(parents=True)
            partition.mkdir()
            dev.mkdir()
            (dev / "259:2").symlink_to(partition)
            (partition / "dev").write_text("259:2\n")
            (partition / "partition").write_text("1\n")
            (partition / "start").write_text(f"{GEOMETRY.partition_start_lba}\n")
            (partition / "size").write_text(f"{GEOMETRY.partition_sectors}\n")
            (namespace / "size").write_text(f"{GEOMETRY.namespace_sectors}\n")
            sector = namespace / "queue" / "logical_block_size"
            sector.write_text("512\n")
            (proc / "fdinfo" / "37").write_text("pos:\t0\nmnt_id:\t49\n")
            mountinfo = proc / "mountinfo"
            mountinfo.write_text(
                "48 1 259:2 / /other rw - xfs /dev/nvme0n1p1 rw\n"
                "49 1 259:2 / /mount\\040point rw - ext4 /dev/root rw\n"
            )
            root.require_ext4_mount(37, "259:2", proc)
            self.assertEqual(root.nvme_geometry("259:2", dev), GEOMETRY)
            with self.assertRaisesRegex(ValueError, "mounted ext4"):
                root.require_ext4_mount(37, "259:1", proc)
            mountinfo.write_text("49 1 259:2 / /mnt rw - xfs /dev/nvme0n1p1 rw\n")
            with self.assertRaisesRegex(ValueError, "mounted ext4"):
                root.require_ext4_mount(37, "259:2", proc)
            sector.write_text("4096\n")
            with self.assertRaisesRegex(ValueError, "512-byte logical"):
                root.nvme_geometry("259:2", dev)
            sector.write_text("512\n")
            (partition / "start").write_text(f"{GEOMETRY.namespace_sectors}\n")
            with self.assertRaisesRegex(ValueError, "partition geometry"):
                root.nvme_geometry("259:2", dev)

    def test_emmc_geometry_requires_the_selected_partition_and_mount(self):
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            dev = base / "dev"
            disk = base / "devices" / "mmcblk0"
            partition = disk / "mmcblk0p1"
            (disk / "queue").mkdir(parents=True)
            partition.mkdir()
            dev.mkdir()
            (dev / "179:1").symlink_to(partition)
            (partition / "dev").write_text("179:1\n")
            (partition / "partition").write_text("1\n")
            (partition / "start").write_text("2048\n")
            (partition / "size").write_text("50000000\n")
            (disk / "size").write_text("60014592\n")
            sector = disk / "queue" / "logical_block_size"
            sector.write_text("512\n")
            self.assertEqual(
                root.disk_geometry("179:1", dev, medium=root.EMMC),
                root.Geometry(60014592, 2048, 50000000, root.EMMC),
            )
            with self.assertRaisesRegex(ValueError, "nvme0n1p1"):
                root.nvme_geometry("179:1", dev)

            for field, value, original in [
                (sector, "4096", "512"), (partition / "partition", "2", "1"),
                (partition / "dev", "179:2", "179:1"),
            ]:
                with self.subTest(field=field.name):
                    field.write_text(value + "\n")
                    with self.assertRaisesRegex(ValueError, "mmcblk0p1"):
                        root.disk_geometry("179:1", dev, medium=root.EMMC)
                    field.write_text(original + "\n")

            proc = base / "proc"
            (proc / "fdinfo").mkdir(parents=True)
            (proc / "fdinfo" / "37").write_text("mnt_id:\t49\n")
            mountinfo = proc / "mountinfo"
            mountinfo.write_text("49 1 179:1 / /mnt rw - ext4 /dev/root rw\n")
            root.require_ext4_mount(37, "179:1", proc, medium=root.EMMC)
            mountinfo.write_text("49 1 179:1 / /mnt rw - xfs /dev/root rw\n")
            with self.assertRaisesRegex(ValueError, "mounted ext4 filesystem on mmcblk0p1"):
                root.require_ext4_mount(37, "179:1", proc, medium=root.EMMC)

            other = base / "devices" / "nvme0n1" / "nvme0n1p1"
            copytree(disk, other.parent)
            (other.parent / partition.name).rename(other)
            (other / "dev").write_text("259:2\n")
            (dev / "259:2").symlink_to(other)
            self.assertEqual(root.nvme_geometry("259:2", dev), root.Geometry(60014592, 2048, 50000000))
            with self.assertRaisesRegex(ValueError, "mmcblk0p1"):
                root.disk_geometry("259:2", dev, medium=root.EMMC)

    def test_fiemap_requires_one_complete_aligned_extent(self):
        size = 128 * 1024 * 1024 + 2 * root.PAGE
        with patch.object(root.fcntl, "ioctl", side_effect=lambda *a: mock_fiemap(*a, size=size)):
            self.assertEqual(root.extent_lba(37, GEOMETRY, size), FIRST)
        for options in [
            {"count": 0}, {"count": 2}, {"flags": 0}, {"flags": 0x801},
            {"flags": 0x2001}, {"logical": root.PAGE}, {"size": size - root.PAGE},
            {"physical": 0}, {"physical": PHYSICAL + root.SECTOR},
            {"physical": GEOMETRY.partition_sectors * root.SECTOR},
        ]:
            with self.subTest(options=options):
                response = {"size": size, **options}
                with patch.object(
                    root.fcntl, "ioctl", side_effect=lambda *a: mock_fiemap(*a, **response)
                ):
                    with self.assertRaisesRegex(ValueError, "FIEMAP"):
                        root.extent_lba(37, GEOMETRY, size)

    def test_staging_and_check_share_digests_and_extract_verbatim(self):
        with tempfile.TemporaryDirectory() as directory, ExitStack() as stack:
            base = Path(directory)
            image, staged, output = (base / name for name in ("image", "staged", "output"))
            data = fixture_image(4 * root.PAGE)
            image.write_bytes(data)
            stack.enter_context(patch.object(root, "read_regular", plain_regular))
            stack.enter_context(patch.object(root, "mounted_geometry", return_value=GEOMETRY))
            stack.enter_context(patch.object(root.fcntl, "ioctl", side_effect=mock_fiemap))
            stack.enter_context(patch.object(root.os, "urandom", return_value=TOKEN))
            recorded = root.create(image, staged)
            self.assertEqual(root.check(staged, output), recorded)
            self.assertEqual(output.read_bytes(), data)
            self.assertEqual(image.read_bytes(), data)
            self.assertEqual(recorded.inner_digest, hashlib.sha256(data).hexdigest())
            guarded = staged.read_bytes()
            head, tail = guarded[:root.PAGE], guarded[-root.PAGE:]
            for page, index in ((head, 0), (tail, 1)):
                fields = struct.pack(
                    "<16s16s6Q16s", b"KerubaNVMeRoot01", TOKEN,
                    GEOMETRY.namespace_sectors, GEOMETRY.partition_start_lba,
                    GEOMETRY.partition_sectors, FIRST, 4, index, UUID,
                )
                self.assertEqual(page, fields + bytes(root.PAGE - len(fields)))
            self.assertEqual(recorded.guard_digest, hashlib.sha256(head + tail).hexdigest())

            for action in (lambda: root.create(image, staged), lambda: root.check(staged, output)):
                with self.assertRaises(FileExistsError):
                    action()
            self.assertEqual(staged.read_bytes(), guarded)
            self.assertEqual(output.read_bytes(), data)

            with staged.open("r+b") as file:
                file.seek(-1, os.SEEK_END)
                file.write(b"x")
            with self.assertRaisesRegex(ValueError, "guards do not match"):
                root.check(staged, None)

    def test_emmc_guards_bind_both_ends_to_the_admitted_medium(self):
        def same_lbas(fd, *, medium=root.NVME):
            return root.Geometry(60014592, 2048, 50000000, medium)

        with tempfile.TemporaryDirectory() as directory, ExitStack() as stack:
            base = Path(directory)
            image, staged, output = (base / name for name in ("image", "staged", "output"))
            data = fixture_image(root.PAGE)
            image.write_bytes(data)
            stack.enter_context(patch.object(root, "read_regular", plain_regular))
            stack.enter_context(patch.object(root, "mounted_geometry", side_effect=same_lbas))
            stack.enter_context(patch.object(root.fcntl, "ioctl", side_effect=mock_fiemap))
            stack.enter_context(patch.object(root.os, "urandom", return_value=TOKEN))
            recorded = root.create(image, staged, medium=root.EMMC)
            self.assertEqual(root.check(staged, output, medium=root.EMMC), recorded)
            self.assertEqual(output.read_bytes(), data)

            guarded = staged.read_bytes()
            for offset, index in [(0, 0), (-root.PAGE, 1)]:
                self.assertEqual(
                    root.GUARD.unpack_from(guarded, offset),
                    (b"KerubaEMMCRoot01", TOKEN, 60014592, 2048, 50000000, FIRST, 1, index, UUID),
                )
            for action in (
                lambda: root.create(image, staged, medium=root.EMMC),
                lambda: root.check(staged, output, medium=root.EMMC),
            ):
                with self.assertRaises(FileExistsError):
                    action()
            self.assertEqual(staged.read_bytes(), guarded)
            self.assertEqual(output.read_bytes(), data)

            wrong_extract = base / "wrong-extract"
            with self.assertRaisesRegex(ValueError, "guards do not match"):
                root.check(staged, wrong_extract)
            self.assertFalse(wrong_extract.exists())
            for offset in (0, len(guarded) - root.PAGE):
                staged.write_bytes(guarded[:offset] + root.MAGIC + guarded[offset + 16:])
                with self.assertRaisesRegex(ValueError, "guards do not match"):
                    root.check(staged, None, medium=root.EMMC)
            staged.write_bytes(guarded)

            nvme = base / "nvme"
            root.create(image, nvme)
            with self.assertRaisesRegex(ValueError, "guards do not match"):
                root.check(nvme, None, medium=root.EMMC)

    def test_cli_selects_only_the_requested_medium_and_prints_its_boot_argument(self):
        result = root.Root(FIRST, 4, TOKEN, "inner", "guard")
        for extra, medium, argument in [
            ([], root.NVME, "keruba.nvme"), (["--emmc"], root.EMMC, "keruba.emmc"),
        ]:
            for command, paths in [("create", ["image", "dest"]), ("check", ["dest"])]:
                with self.subTest(command=command, medium=medium):
                    output = io.StringIO()
                    with patch.object(root.sys, "platform", "linux"), redirect_stdout(output), \
                         patch.object(root, command, return_value=result) as run:
                        root.main([*extra, command, *paths])
                    run.assert_called_once_with(
                        *(paths if command == "create" else ["dest", None]), medium=medium
                    )
                    self.assertEqual(output.getvalue().splitlines(), [
                        f"{argument}={FIRST}:4:{TOKEN.hex()}",
                        "inner_sha256=inner",
                        "guard_sha256=guard",
                    ])

    def test_fragmentation_reports_only_the_file_created_for_this_attempt(self):
        with tempfile.TemporaryDirectory() as directory, ExitStack() as stack:
            base = Path(directory)
            image, staged = base / "image", base / "staged"
            image.write_bytes(fixture_image(root.PAGE))
            stack.enter_context(patch.object(root, "read_regular", plain_regular))
            stack.enter_context(patch.object(root, "mounted_geometry", return_value=GEOMETRY))
            stack.enter_context(
                patch.object(root.fcntl, "ioctl", side_effect=lambda *a: mock_fiemap(*a, count=2))
            )
            with self.assertRaisesRegex(ValueError, f"single FIEMAP extent.*file retained at {staged}"):
                root.create(image, staged)
            self.assertEqual(staged.stat().st_size, 3 * root.PAGE)
            with self.assertRaises(FileExistsError):
                root.create(image, staged)

    def test_image_geometry_requires_exact_aligned_bytes(self):
        with tempfile.TemporaryFile() as file:
            for size in (64, 96, 128):
                size *= 1024 * 1024
                file.seek(0)
                header = fixture_image(root.PAGE)
                struct.pack_into("<I", header, 1028, size // root.PAGE)
                file.write(header)
                file.truncate(size)
                file.flush()
                self.assertEqual(root.filesystem_uuid(file.fileno(), 0, size), UUID)
                with self.assertRaisesRegex(ValueError, "block count"):
                    root.filesystem_uuid(file.fileno(), 0, size + root.PAGE)
                with self.assertRaisesRegex(ValueError, "multiple of 4096"):
                    root.filesystem_uuid(file.fileno(), 0, size + 1)


if __name__ == "__main__":
    unittest.main()
