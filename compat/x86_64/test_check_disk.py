# SPDX-License-Identifier: MIT
"""Host-only tests of native x86-64 ext4 evidence and boot accounting."""

from argparse import Namespace
from collections import Counter
from copy import deepcopy
import json
from pathlib import Path
import shlex
import struct
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import check_disk as check

CPUS = 4
TIMEOUT = 37
TOTALS = {"keruba": 100, "linux": 94, "clean": 190, "recovery_required": 4}
SHA = check.sha
ARTIFACTS = check.GATE["artifact_hash"]
EXPECTED_BOOTS = check.REVIEW["expected_boots"]


def review_profile(native_tools=True):
    return check.REVIEW["X86Profile"]("kvm", native_tools)


class PlanTests(unittest.TestCase):
    def test_plan_is_guest_only_and_covers_every_cpu_count(self):
        for cpus in range(1, 5):
            with self.subTest(cpus=cpus):
                items = list(check.guest_plan(cpus, TIMEOUT))
                names = [item["name"] for item in items]
                self.assertEqual(len(names), 39)
                self.assertEqual(len(set(names)), len(names))
                self.assertNotIn("native-tests", names)
                self.assertNotIn("classic-indexed", names)
                self.assertIn("modern-indexed", names)
                self.assertIn("journal-group-recovery", names)
                for item in items:
                    command = item["command"]
                    self.assertEqual(command[command.index("--cpus") + 1], str(cpus))
                    self.assertEqual(command[command.index("--timeout") + 1], str(TIMEOUT))
                    self.assertIn("--kernel", command)

    def test_suite_argv_preserves_spaces_and_selects_native_probes(self):
        plan = {item["name"]: item for item in check.guest_plan(CPUS, TIMEOUT)}
        out = Path("/archive directory/with spaces")
        qemu = Path("/host tools/qemu-system-x86_64")
        args = Namespace(accel="kvm", probes=Path("/source probes"), clang="/host tools/clang")
        argv = check.command(plan["modern-xattr"], args, out, qemu)
        self.assertEqual(argv, [
            sys.executable, "-B", "compat/ext4/test_xattr.py", "--kernel", str(out / "kernel.Image"),
            "--linux-image", str(out / "linux.Image"), "--qemu", str(qemu), "--cpus", "4",
            "--out", str(out / "modern-xattr"), "--modern", "--inodes", "4096",
            "--clang", args.clang, "--timeout", "37", "--x86_64", "--accel", "kvm",
            "--busybox", str(out / "busybox"), "--probes", str(out / "probes"),
        ])
        self.assertNotIn("--probes", check.command(plan["classic-root"], args, out, qemu))
        args.probes = None
        self.assertNotIn("--probes", check.command(plan["modern-xattr"], args, out, qemu))


class RecordedBootTests(unittest.TestCase):
    def setUp(self):
        tmp = self.enterContext(TemporaryDirectory())
        self.directory = Path(tmp) / "classic-root"
        self.directory.mkdir()
        self.base = Path("/original collector/with spaces")
        self.qemu = "/original tools/qemu-system-x86_64"
        self.boots = list(EXPECTED_BOOTS("root", CPUS))
        disk = self.directory / "root.img"
        # The reviewer reads ext4 superblock geometry. Keep the rest sparse.
        header = bytearray(1024)
        for offset, value in zip((0, 4, 24, 32, 92, 96, 100), (256, 4096, 2, 32768, 0, 0x42, 0x63)):
            struct.pack_into("<I", header, offset, value)
        struct.pack_into("<H", header, 56, 0xEF53)
        struct.pack_into("<H", header, 88, 256)
        with disk.open("wb") as stream:
            stream.truncate(16 << 20)
            stream.seek(1024)
            stream.write(header)
        digest = SHA(disk)
        for boot in self.boots:
            self.write_boot(boot, digest)

    def write_boot(self, boot, digest):
        args = check.REVIEW["DRIVER"]["fixture_command"](
            self.qemu, self.base / check.REVIEW["KERNELS"][boot.guest], None,
            self.base / self.directory.name / boot.disk, cpus=CPUS, readonly=boot.readonly,
            root=boot.root, x86=True, accel="kvm",
        )
        record = self.directory / boot.label
        record.with_suffix(".command.txt").write_text(shlex.join(args) + "\n")
        marks = b"ROOT-TEST-PASS\r\nROOT-STATUS:0\r\n"
        if boot.guest == "linux":
            serial = (b"[    0.000000] Linux version 6.12.121 (builder@test)\r\n"
                      b"[    0.123456] smpboot: Total of 4 processors activated (28799.98 BogoMIPS)\r\n"
                      + marks + b"[    1.000000] reboot: Power down\r\n")
        else:
            serial = (b"Keruba x86_64 / PVH 0x21e0\nKeruba CPL3 /sbin/init entry=0x401000 sp=0x3feffe90\n"
                      b"Keruba SMP online=4\n" + marks
                      + b"Keruba SMP parked=3 migrations=15 overlap_ns=123\nKeruba power down\n")
        record.with_suffix(".serial.log").write_bytes(serial)
        record.with_suffix(".stderr.log").touch()
        record.with_suffix(".sha256").write_text(digest + "\n")
        fsck = "e2fsck 1.47\n" + "".join(f"Pass {number}: pass\n" for number in range(1, 6))
        record.with_suffix(".e2fsck.log").write_text(fsck + "./image: 12/256 files, 68/4096 blocks\n")

    def review(self, origins=None, native_tools=True):
        return check.REVIEW["review_suite"](self.directory, CPUS, 19, origins, x86=review_profile(native_tools))

    def test_complete_suite_uses_real_command_and_geometry_review(self):
        origins = set()
        counts, facts = self.review(origins)
        self.assertEqual(counts, {"linux": 1, "keruba": 3, "clean": 4})
        self.assertEqual(origins, {(str(self.base), self.qemu)})
        self.assertEqual(facts, {
            "volume": {"size_mib": 16, "inodes": 256, "blocks_per_group": 32768},
            "readonly_sha256": SHA(self.directory / "root.img"),
        })

    def test_wrong_native_qemu_arguments_are_rejected(self):
        path = self.directory / "boot-3.command.txt"
        good = shlex.split(path.read_text())
        for flag, wrong in (("-accel", "tcg"), ("-smp", "2"), ("-kernel", str(self.base / "linux.Image"))):
            changed = list(good)
            changed[changed.index(flag) + 1] = wrong
            path.write_text(shlex.join(changed))
            with self.subTest(flag=flag), self.assertRaisesRegex(ValueError, "QEMU command"):
                self.review()
        changed = list(good)
        device = changed.index("-blockdev") + 1
        block = json.loads(changed[device])
        self.assertTrue(block["file"]["read-only"])
        block["file"]["read-only"] = False
        changed[device] = json.dumps(block)
        path.write_text(shlex.join(changed))
        with self.assertRaisesRegex(ValueError, "QEMU command"):
            self.review()

    def test_wrong_guest_cpu_count_missing_logs_and_unexpected_failures(self):
        path = self.directory / "boot-1.serial.log"
        good = path.read_bytes()
        for old, new, diagnosis in (
            (b"6.12.121", b"6.12.120", "version"),
            (b"Total of 4 processors", b"Total of 3 processors", "CPU count"),
            (b"ROOT-STATUS:0", b"ROOT-STATUS:1", "pass markers"),
            (b"reboot: Power down", b"reboot: Restarting system", "poweroff"),
        ):
            self.assertIn(old, good)
            path.write_bytes(good.replace(old, new))
            with self.subTest(old=old), self.assertRaisesRegex(ValueError, diagnosis):
                self.review()
        path.write_bytes(good)
        (self.directory / "extra.serial.log").write_bytes(good)
        with self.assertRaisesRegex(ValueError, "guest log set"):
            self.review()

    def test_readonly_effect_hash_and_native_formatter_output_are_checked(self):
        with self.assertRaisesRegex(ValueError, "clean five-pass e2fsck"):
            self.review(native_tools=False)
        (self.directory / "boot-3.sha256").write_text("0" * 64 + "\n")
        with self.assertRaisesRegex(ValueError, "read-only disk changed"):
            self.review()

    def test_interruption_counts_as_recovery_required_only_with_dirty_evidence(self):
        directory = self.directory.parent / "journal-held"
        directory.mkdir()
        boot = next(EXPECTED_BOOTS("held", CPUS))
        record = directory / boot.label
        (directory / boot.disk).write_bytes(b"placeholder interrupted disk")
        args = check.REVIEW["DRIVER"]["fixture_command"](
            self.qemu, self.base / "kernel.Image", None, self.base / directory.name / boot.disk,
            cpus=CPUS, root=True, x86=True, accel="kvm",
        )
        record.with_suffix(".command.txt").write_text(shlex.join(args) + "\n")
        record.with_suffix(".serial.log").write_bytes(
            b"Keruba x86_64 / PVH 0x21e0\nKeruba CPL3 /sbin/init entry=0x401000 sp=0x3feffe90\n"
            b"Keruba SMP online=4\nHELD-INODES:12:13\nHELD-CRASH-READY\n"
        )
        record.with_suffix(".stderr.log").touch()
        record.with_suffix(".logdump.txt").write_text("journal records\n")
        dirty = record.with_suffix(".e2fsck.txt")
        dirty.write_text("journal recovery required\n")

        def review():
            return check.REVIEW["review_boot"](directory, "held", boot, CPUS, set(), x86=review_profile())

        self.assertEqual(review(), "recovery_required")
        dirty.write_text("clean shutdown\n")
        with self.assertRaisesRegex(ValueError, "dirty Linux specimen"):
            review()


class ManifestTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.out = root / "evidence"
        self.original_out = Path("/original collector/with spaces")
        self.out.mkdir()
        (self.out / "logs").mkdir()
        self.qemu = root / "qemu"
        self.qemu.write_bytes(b"QEMU test stand-in")
        for name, data in {"busybox": b"BusyBox", "linux.Image": b"Linux", "kernel.Image": b"Keruba"}.items():
            (self.out / name).write_bytes(data)
        hashes = {name: SHA(self.out / name) for name in ("busybox", "linux.Image", "kernel.Image")}
        self.enterContext(patch.dict(check.X86, BUSYBOX_SHA=hashes["busybox"], LINUX_SHA=hashes["linux.Image"]))
        sources = {"kernel_sources": "a" * 64, "test_sources": "b" * 64}
        self.enterContext(patch.object(check, "inputs", return_value=sources))
        self.seen = []
        self.origins = None
        self.enterContext(patch.dict(check.REVIEW, review_suite=self.review_suite_fixture))

        probes = self.out / "probes"
        probes.mkdir()
        (probes / "test.elf").write_bytes(b"fixture binary")
        args = Namespace(accel="kvm", probes=probes, clang="clang")
        suites = {}
        for item in check.guest_plan(CPUS, TIMEOUT):
            name = item["name"]
            suite = self.out / name
            suite.mkdir()
            (suite / "guest.log").write_text(f"evidence for {name}\n")
            log = self.out / item["log"]
            log.write_text("test completed\n")
            suites[name] = {"argv": check.command(item, args, self.original_out, self.qemu), "status": 0,
                            "log": SHA(log), "artifacts": ARTIFACTS(suite)}
        self.report = {"schema": check.SCHEMA, "result": "pass", "cpus": CPUS,
                       "accel": "kvm", "native_tools": True, "timeout": TIMEOUT, "clang": args.clang,
                       "tools": {"qemu": {"sha256": SHA(self.qemu), "version": "QEMU emulator version 9.2.0"},
                                 "rustc": {"sha256": "c" * 64, "version": "rustc 1.100.1"},
                                 "python": {"sha256": SHA(Path(sys.executable)), "version": sys.version.split()[0]},
                                 "e2fsck": {"sha256": "d" * 64, "version": "e2fsck 1.47.0"}},
                       "sources": dict(sources), "images": hashes, "probes": ARTIFACTS(probes), "suites": suites}

    def review(self, report=None):
        self.origins = None
        self.seen.clear()
        return check.review(self.out, self.report if report is None else report)

    def review_suite_fixture(self, path, cpus, busybox_size, origins, *, x86):
        self.assertEqual(cpus, CPUS)
        self.assertEqual(busybox_size, len(b"BusyBox"))
        self.assertEqual(x86, review_profile())
        if self.origins is None:
            self.origins = origins
        self.assertIs(origins, self.origins)
        origins.add((str(self.original_out), str(self.qemu)))
        self.seen.append(path.name)
        counts = Counter()
        for boot in EXPECTED_BOOTS(path.name.rsplit("-", 1)[1], cpus):
            counts[boot.guest] += 1
            result = "recovery_required" if boot.label in ("forced", "linux-specimen/forced") else "clean"
            counts[result] += 1
        return counts, {"completed": True}

    def test_complete_manifest_returns_actual_guest_and_recovery_counts(self):
        check.save(self.out, self.report)
        self.assertEqual(json.loads((self.out / "manifest.json").read_text()), self.report)
        self.assertFalse((self.out / "manifest.tmp").exists())
        summary = self.review()
        self.assertEqual(summary["boots"], TOTALS)
        self.assertEqual(self.seen, [item["name"] for item in check.guest_plan(CPUS, TIMEOUT)])
        self.assertEqual(summary["suites"], {name: {"completed": True} for name in self.seen})

    def test_reviewer_rejects_wrong_schema_profile_and_sources(self):
        for key, wrong, message in (
            ("schema", "wrong", "incomplete disk run"), ("result", "incomplete", "incomplete disk run"),
            ("cpus", True, "profile"), ("cpus", 5, "profile"), ("accel", "hvf", "profile"),
            ("native_tools", 1, "formatter profile"), ("timeout", -1, "guest timeout"),
            ("timeout", True, "guest timeout"), ("clang", "", "compiler name"),
            ("sources", {}, "sources changed"),
        ):
            with self.subTest(key=key, wrong=wrong), self.assertRaisesRegex(ValueError, message):
                self.review({**self.report, key: wrong})

    def test_reviewer_rejects_missing_suites_failed_status_and_changed_artifacts(self):
        bad = deepcopy(self.report)
        del bad["suites"]["journal-recovery"]
        with self.assertRaisesRegex(ValueError, "disk suite set"):
            self.review(bad)
        bad = deepcopy(self.report)
        bad["suites"]["classic-root"]["status"] = 1
        with self.assertRaisesRegex(ValueError, "classic-root did not complete"):
            self.review(bad)
        for file, diagnosis in (
            ("kernel.Image", "kernel.Image changed"), ("busybox", "busybox changed"),
            ("probes/test.elf", "probe artifacts changed"), ("logs/classic-root.log", "did not complete"),
            ("classic-root/guest.log", "classic-root evidence changed"),
        ):
            path = self.out / file
            original = path.read_bytes()
            path.write_bytes(original + b"modified")
            try:
                with self.subTest(file=file), self.assertRaisesRegex(ValueError, diagnosis):
                    self.review()
            finally:
                path.write_bytes(original)

    def test_reviewer_rejects_missing_boots_and_wrong_recovery_counts(self):
        for adjusted in (Counter(keruba=-1, clean=-1), Counter(clean=1, recovery_required=-1),
                         Counter(keruba=-1, linux=1)):
            def changed(path, *args, **kwargs):
                counts, facts = self.review_suite_fixture(path, *args, **kwargs)
                if path.name == "journal-recovery":
                    counts.update(adjusted)
                return counts, facts

            with self.subTest(adjusted=adjusted), patch.dict(check.REVIEW, review_suite=changed):
                with self.assertRaisesRegex(ValueError, "unexpected ext4 boot coverage"):
                    self.review()

    def test_top_level_argv_is_bound_to_plan_and_original_paths(self):
        for flag, wrong in (("--cpus", "2"), ("--timeout", "38"), ("--accel", "tcg"),
                            ("--clang", "cc"), ("--probes", str(self.out / "probes"))):
            bad = deepcopy(self.report)
            argv = bad["suites"]["modern-xattr"]["argv"]
            argv[argv.index(flag) + 1] = wrong
            with self.subTest(flag=flag), self.assertRaisesRegex(ValueError, "modern-xattr suite command changed"):
                self.review(bad)

    def test_tool_metadata_and_executable_digests_are_checked(self):
        bad = deepcopy(self.report)
        del bad["tools"]["e2fsck"]
        with self.assertRaisesRegex(ValueError, "tool set"):
            self.review(bad)
        bad = deepcopy(self.report)
        bad["tools"]["rustc"]["sha256"] = "short"
        with self.assertRaisesRegex(ValueError, "rustc metadata"):
            self.review(bad)
        bad = deepcopy(self.report)
        bad["tools"]["python"]["sha256"] = "e" * 64
        with self.assertRaisesRegex(ValueError, "Python executable changed"):
            self.review(bad)
        self.qemu.write_bytes(b"changed QEMU")
        with self.assertRaisesRegex(ValueError, "QEMU executable changed"):
            self.review()

    def test_summary_requires_one_origin_for_all_nested_boots(self):
        for wrong_origin in (set(), {(str(self.original_out), str(self.qemu)), ("/other", str(self.qemu))}):
            def review_suite(path, cpus, busybox_size, origins, *, x86):
                counts, facts = self.review_suite_fixture(path, cpus, busybox_size, origins, x86=x86)
                origins.clear()
                origins.update(wrong_origin)
                return counts, facts

            with self.subTest(origins=wrong_origin), patch.dict(check.REVIEW, review_suite=review_suite):
                with self.assertRaisesRegex(ValueError, "boot origins"):
                    self.review()


if __name__ == "__main__":
    unittest.main()
