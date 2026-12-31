#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Host-only review tests using synthetic records and captured bytes."""

from hashlib import sha256
import json
from pathlib import Path
import shlex
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import review_install as review

CPUS = 4
ACCEL = "kvm"
KERNEL_SHA = "a" * 64
ORIGIN = Path("/recorded/private/run")
QEMU = "/recorded/bin/qemu-system-x86_64"
INSTALL = review.INSTALL
SSH = review.SSH
FSCK = "e2fsck test\n" + "".join(f"Pass {n}: check\n" for n in range(1, 6)) + "./image: 1/2 files, 3/4 blocks\n"


def disk(path, tag):
    with path.open("wb") as image:
        image.truncate(16 << 20)
        image.seek(1024 + 0x38)
        image.write(b"\x53\xef\x01\x00")
        image.seek(1024 + 0x5c)
        image.write(b"\x04")
        image.seek(4096)
        image.write(tag)
    return review.SHA(path)


def serial(guest, *, root=True):
    if guest == "linux":
        return (b"[    0.000000] Linux version 6.12.121 test\n"
                b"[    0.123456] smpboot: Total of 4 processors activated test\n"), b"reboot: Power down\n"
    init = b"/sbin/init" if root else b"/init"
    return (b"Keruba x86_64 / PVH 0x100000\nKeruba CPL3 " + init + b" entry=0x401000\n"
            b"Keruba SMP online=4\nKeruba SMP parked=3 migrations=1\n"), b"Keruba power down\n"


class ReviewerTests(unittest.TestCase):
    def setUp(self):
        directory = self.enterContext(TemporaryDirectory())
        self.out = Path(directory)
        self.manifest = self.out / "manifest.json"

    def save(self, manifest):
        self.manifest.write_text(json.dumps(manifest))

    def install(self):
        busybox = b"synthetic pinned BusyBox"
        pin = sha256(busybox).hexdigest()
        self.enterContext(patch.dict(review.PROFILE, BUSYBOX_SHA=pin))
        archive = INSTALL["DRIVER"]["archive"](busybox, x86=True)
        (self.out / "install.cpio").write_bytes(archive)
        folder = self.out / "archive"
        folder.mkdir()
        installed = disk(self.out / "root.img", b"installed")
        exchanged = disk(folder / "root.img", b"tree")
        empty = "1" * 64
        manifest = {"schema": "keruba-install/1", "result": "pass", "cpus": CPUS, "arch": "x86_64",
                    "busybox_sha256": pin, "archive_sha256": sha256(archive).hexdigest(), "size_mib": 16,
                    "root_sha256": installed, "empty_sha256": empty, "boots": {}, "archive_boots": {},
                    "qemu": "QEMU emulator version 10.2.0"}
        verify = INSTALL["verify_commands"](pin)
        stages = (
            ("install", "keruba", INSTALL["INSTALL"], self.out, False, "2" * 64),
            ("keruba", "keruba", verify + INSTALL["WRITE"], self.out, False, installed),
            ("linux", "linux", verify + INSTALL["READ_ONLY"], self.out, True, installed),
            ("keruba-pack", "keruba", INSTALL["PACK"], folder, False, "3" * 64),
            ("linux-repack", "linux", INSTALL["REPACK"], folder, False, "4" * 64),
            ("keruba-deploy", "keruba", INSTALL["DEPLOY"], folder, False, exchanged),
            ("linux-inspect", "linux", INSTALL["INSPECT"], folder, True, exchanged),
        )
        before = empty
        for name, guest, commands, path, readonly, after in stages:
            image = ORIGIN / ("linux.bzImage" if guest == "linux" else "keruba.elf")
            initrd = ORIGIN / "install.cpio" if name == "install" else None
            manifest["boots" if path == self.out else "archive_boots"][name] = {
                "kernel_sha256": review.PROFILE["LINUX_SHA"] if guest == "linux" else KERNEL_SHA,
                "before": before, "after": after, "initrd": bool(initrd), "read_only": readonly,
            }
            before = after
            launch = INSTALL["DRIVER"]["fixture_command"](
                QEMU, image, initrd, ORIGIN / path.relative_to(self.out) / "root.img", cpus=CPUS,
                root=not initrd, readonly=readonly, x86=True, accel=ACCEL,
            )
            marker = f"INSTALL-OK-{name}"
            steps = commands + [f'[ "$(nproc)" = {CPUS} ]', f"echo {marker}"]
            head, tail = serial(guest, root=not initrd)
            (path / (name + ".serial.log")).write_bytes(head + marker.encode() + b"\nROOT-TEST-PASS\nROOT-STATUS:0\n" + tail)
            (path / (name + ".command.txt")).write_text(shlex.join(launch) + "\n")
            (path / (name + ".stdin")).write_bytes(INSTALL["test_root"].shell_input(steps))
            (path / (name + ".stderr.log")).write_bytes(b"")
            (path / (name + ".e2fsck.log")).write_text(FSCK)
        self.save(manifest)

    def ssh(self):
        final = disk(self.out / "data.img", b"exchange")
        manifest = {"schema": "keruba-ssh-disk/1", "result": "pass", "cpus": CPUS, "boots": {},
                    "source_sha256": {name: review.SHA(review.ROOT / name) for name in review.SSH_SOURCES},
                    "binaries": {name: {"sha256": review.PROFILE[key]} for name, key in
                                 (("busybox", "BUSYBOX_SHA"), ("dropbear", "DROPBEAR_SHA"),
                                  ("dropbearkey", "DROPBEARKEY_SHA"))}}
        before = "1" * 64
        for guest, phase, readonly, after in (("keruba", "create", False, "2" * 64),
                                             ("linux", "append", False, final),
                                             ("keruba", "inspect", True, final),
                                             ("linux", "inspect", True, final)):
            name = f"{guest}-{phase}"
            folder = self.out / name
            folder.mkdir()
            case = review.SSH_DISK["exchange"](phase, CPUS)
            head, tail = serial(guest, root=False)
            if guest == "linux":
                head = b""  # Quiet boot can omit the Linux startup banner.
            files = dict.fromkeys(review.SSH_FILES, b"")
            files.update({"stdout.bin": case.stdout, "stderr.bin": case.stderr, "e2fsck.log": FSCK.encode(),
                          "serial.log": head + b"Not backgrounding\nKERUBA-SSH v1 poweroff requested\n" + tail})
            for filename, data in files.items():
                (folder / filename).write_bytes(data)
            port = 22000 + len(manifest["boots"])
            image = ORIGIN / ("linux.bzImage" if guest == "linux" else "keruba.elf")
            ssh = "/recorded/bin/ssh"
            manifest["boots"][name] = {
                "phase": phase, "result": "pass", "before": before, "after": after,
                "kernel_sha256": review.PROFILE["LINUX_SHA"] if guest == "linux" else KERNEL_SHA,
                "qemu": {"path": QEMU}, "ssh": {"path": ssh}, "status": 0,
                "poweroff": {"graceful": True, "qemu_status": 0}, "qemu_exit": 0, "qemu_exit_before_cleanup": 0,
                "archive": {"bytes": 10000, "sha256": ("5" if readonly else "6") * 64},
                "qemu_argv": review.PROFILE["qemu_command"](
                    QEMU, image, "<private-temp>/initramfs.cpio", cpus=CPUS, accel=ACCEL,
                    network=True, serial=ORIGIN / name / "serial.log", port=port, disk=ORIGIN / "data.img",
                    readonly=readonly),
                "ssh_argv": SSH["ssh_command"](ssh, port, "<private-temp>/client", f"<private-temp>/known_hosts-{port}"),
                "evidence_sha256": {filename: sha256(data).hexdigest() for filename, data in files.items()},
                "input_sha256": sha256(case.input).hexdigest(), "output_sha256": sha256(case.stdout).hexdigest(),
            }
            before = after
        self.save(manifest)
        return manifest

    def test_install_replay_rechecks_commands_and_clean_hash_chain(self):
        self.install()
        result = review.review_install(self.out, KERNEL_SHA, CPUS, ACCEL)
        self.assertEqual(len(result["boots"]), 7)
        self.assertNotIn(str(ORIGIN), json.dumps(result))
        capture = self.out / "archive" / "linux-inspect.stdin"
        capture.write_bytes(capture.read_bytes().replace(b"cat etc/settings", b"echo second"))
        with self.assertRaisesRegex(ValueError, "installer commands differ"):
            review.review_install(self.out, KERNEL_SHA, CPUS, ACCEL)

    def test_ssh_replay_detects_changed_stream_even_if_capture_is_rehashed(self):
        manifest = self.ssh()
        result = review.review_ssh_disk(self.out, KERNEL_SHA, CPUS, ACCEL)
        self.assertEqual(len(result["boots"]), 4)
        self.assertNotIn("<private-temp>", json.dumps(result))
        capture = self.out / "linux-append" / "stdout.bin"
        capture.write_bytes(capture.read_bytes()[:-1] + b"X")
        record = manifest["boots"]["linux-append"]
        record["output_sha256"] = record["evidence_sha256"]["stdout.bin"] = review.SHA(capture)
        self.save(manifest)
        with self.assertRaisesRegex(SSH["RunError"], "stdout did not match"):
            review.review_ssh_disk(self.out, KERNEL_SHA, CPUS, ACCEL)

    def test_ssh_replay_refuses_retained_credential_archive(self):
        self.ssh()
        (self.out / "keruba-create" / "initramfs.cpio").write_bytes(b"unexpected archive")
        with self.assertRaisesRegex(ValueError, "unexpected SSH capture files"):
            review.review_ssh_disk(self.out, KERNEL_SHA, CPUS, ACCEL)


if __name__ == "__main__":
    unittest.main()
