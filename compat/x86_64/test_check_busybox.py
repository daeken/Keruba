# SPDX-License-Identifier: MIT
"""Regression checks for the paired x86-64 BusyBox observation."""

from argparse import Namespace
from copy import deepcopy
from hashlib import sha256
import json
from pathlib import Path
import runpy
import stat
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import check_busybox as check

REF = check.REFERENCE
OBSERVED = REF["expected_observation"]()
FRAMES = runpy.run_path(str(check.ROOT / "compat/test_run_busybox_reference.py"))["frames_for_observation"]
PAUSE = REF["INTERRUPT_PAUSE_NS"]
ENTRY = 0x401000
INITRD = 0x48000000
ARCHIVE_SIZE = 0x140000
TIMINGS = [
    {"phase": phase, "marker_ns": phase * (2 * PAUSE),
     "sent_ns": phase * (2 * PAUSE) + (PAUSE if phase == 2 else 0)}
    for phase in range(len(REF["DRIVE"]))
]


def linux_raw(cpus, observation=OBSERVED):
    plural = "CPU" if cpus == 1 else "CPUs"
    boot = (
        f"[    0.000000] Linux version {REF['LINUX_VERSION']} (builder@test) (gcc 14.2.0) #1 SMP\r\n"
        f"[    0.152802] smp: Brought up 1 node, {cpus} {plural}\r\n"
        f"[    0.152971] smpboot: Total of {cpus} processors activated (28799.98 BogoMIPS)\r\n"
    ).encode()
    return boot + FRAMES(observation) + b"[    1.009844] reboot: Power down\r\n"


def keruba_raw(cpus, observation=OBSERVED, archive_size=ARCHIVE_SIZE):
    boot = (f"Keruba x86_64 / PVH 0x21e0\nKeruba initrd {INITRD:#x}..{INITRD + archive_size:#x}, 16384 frames\n"
            f"Keruba CPL3 /init entry={ENTRY:#x} sp=0x3feffe90\n").encode()
    counters = b""
    if cpus > 1:
        boot += f"Keruba SMP online={cpus}\n".encode()
        counters = b"Keruba SMP outstanding_at_stop=0\n"
        for cpu in range(cpus):
            counters += f"Keruba SMP cpu={cpu} runs=24 timer=3\n".encode()
        counters += f"Keruba SMP parked={cpus - 1} migrations=18 overlap_ns=44\n".encode()
    return boot + FRAMES(observation) + counters + b"Keruba power down\n"


def serial_evidence(boot):
    (boot / "qemu-stderr.log").write_bytes(b"")
    REF["record_json"](boot / "serial-input.json", check.STDIN_HEX)
    REF["record_json"](boot / "serial-timing.json", TIMINGS)


class TransportTests(unittest.TestCase):
    def test_linux_accepts_timestamped_uniprocessor_and_smp_output(self):
        for cpus in range(1, 5):
            with self.subTest(cpus=cpus):
                check.check_linux_transport(linux_raw(cpus), cpus)

    def test_linux_rejects_wrong_duplicate_untimestamped_or_late_markers(self):
        good = linux_raw(4)
        banner, online, activated, *_ = good.splitlines(keepends=True)
        for mutated in (
            good.replace(b"Linux version 6.12.121", b"Linux version 6.12.120"),
            good.replace(banner, banner * 2),
            good.replace(online, online * 2),
            good.replace(activated, activated * 2),
            good.replace(b"Brought up 1 node, 4 CPUs", b"Brought up 1 node, 2 CPUs"),
            good.replace(b"Total of 4 processors", b"Total of 3 processors"),
            good.replace(activated, activated.split(b"] ", 1)[1]),
            good.replace(online + activated, activated + online),
            good.replace(b"[    1.009844] reboot: Power down\r\n", b""),
            good + b"[    1.010000] reboot: Power down\r\n",
            good + b"[    1.010000] unexpected message\r\n",
            good.replace(banner, banner + b"[    0.000001] BUG: planted diagnostic\r\n"),
        ):
            with self.subTest(mutated=mutated[:190]), self.assertRaises(check.ObservationError):
                check.check_linux_transport(mutated, 4)

    def test_keruba_checks_hand_off_cpl3_entry_and_smp_shutdown(self):
        for cpus in range(1, 5):
            check.check_keruba_transport(keruba_raw(cpus), cpus, ARCHIVE_SIZE, ENTRY)
        good = keruba_raw(4)
        for old, new in (
            (b"PVH 0x21e0", b"PVH 0x100000"), (b"0x48140000", b"0x48140001"),
            (b"Keruba CPL3", b"Keruba EL0"), (b"0x401000", b"0x401010"),
            (b"0x3feffe90", b"0x3feffe91"), (b"SMP online=4", b"SMP online=3"),
            (b"outstanding_at_stop=0", b"outstanding_at_stop=1"), (b"cpu=2", b"cpu=1"),
            (b"parked=3", b"parked=2"), (b"Keruba power down\n", b"Keruba power down\nextra\n"),
        ):
            self.assertIn(old, good)
            with self.subTest(old=old), self.assertRaises(check.ObservationError):
                check.check_keruba_transport(good.replace(old, new), 4, ARCHIVE_SIZE, ENTRY)


class ObservationTests(unittest.TestCase):
    def setUp(self):
        directory = self.enterContext(TemporaryDirectory())
        self.boot = Path(directory)
        serial_evidence(self.boot)

    def validate(self, raw, status=0):
        return check.validate_boot(self.boot, raw, status, guest="keruba", cpus=4,
                                   archive_bytes=ARCHIVE_SIZE, entry=ENTRY, expected=OBSERVED)

    def test_valid_boot_preserves_all_observations(self):
        self.assertEqual(self.validate(keruba_raw(4)), OBSERVED)
        self.assertEqual(json.loads((self.boot / "result.json").read_bytes()), OBSERVED)

    def test_wrong_byte_wait_status_transcript_or_eof_is_rejected(self):
        for name, field, value in (
            ("m3-write-exit", "stdout_hex", "4b4552554241204d33010a"),
            ("busybox-missing", "stderr_hex", "00"), ("busybox-false", "status", ["exit", 0]),
            ("m3-deferred-call", "status", ["exit", 77]),
        ):
            observed = deepcopy(OBSERVED)
            observed["cases"][name][field] = value
            with self.subTest(name=name), self.assertRaisesRegex(check.RunError, name):
                self.validate(keruba_raw(4, observed))
        good = keruba_raw(4)
        for bad in (good.replace(b"keruba$ exit 7", b"keruba$ exit 0"),
                    good.replace(check.PREFIX + b"eof stderr 0\r\n", b"", 1)):
            with self.assertRaises(check.RunError):
                self.validate(bad)

    def test_wrong_qemu_status_stderr_and_interactive_driver_evidence(self):
        good = keruba_raw(4)
        with self.assertRaisesRegex(check.ObservationError, "QEMU exited with status 17"):
            self.validate(good, 17)
        (self.boot / "qemu-stderr.log").write_bytes(b"unexpected")
        with self.assertRaisesRegex(check.ObservationError, "stderr"):
            self.validate(good)
        serial_evidence(self.boot)
        REF["record_json"](self.boot / "serial-input.json", [*check.STDIN_HEX[:-1], "00"])
        with self.assertRaisesRegex(check.ObservationError, "interactive input"):
            self.validate(good)
        serial_evidence(self.boot)
        too_early = deepcopy(TIMINGS)
        too_early[2]["sent_ns"] -= 1
        REF["record_json"](self.boot / "serial-timing.json", too_early)
        with self.assertRaisesRegex(check.RunError, "required pause"):
            self.validate(good)


class RunnerTests(unittest.TestCase):
    def test_commands_only_substitute_kernel_and_retain_other_parameters(self):
        for network in (False, True):
            left = check.command("qemu", "linux", "/tmp/initramfs.cpio", cpus=4, accel="kvm", network=network)
            right = check.command("qemu", "keruba", "/tmp/initramfs.cpio", cpus=4, accel="kvm", network=network)
            self.assertEqual([i for i, (a, b) in enumerate(zip(left, right, strict=True)) if a != b],
                             [left.index("-kernel") + 1])
            self.assertEqual(right[right.index("-machine") + 1], "pc-q35-9.2,i8042=off")
            self.assertNotIn("quiet", right[right.index("-append") + 1].split())
            self.assertEqual("-netdev" in left, network)

    def test_four_fresh_boots_share_one_archive_and_retain_evidence(self):
        with TemporaryDirectory() as directory:
            tmp = Path(directory).resolve()
            linux = tmp / "linux"
            linux.write_bytes(b"pinned linux")
            keruba = tmp / "keruba"
            keruba.write_bytes(b"keruba")
            archive = tmp / "archive.cpio"
            init = bytearray(64)
            init[:7] = b"\x7fELF\x02\x01\x01"
            init[16:20] = b"\x02\x00\x3e\x00"
            init[24:32] = ENTRY.to_bytes(8, "little")
            bb = b"pinned busybox"
            entries = [REF["Entry"]("init", stat.S_IFREG | 0o755, bytes(init)),
                       REF["Entry"]("bin/busybox", stat.S_IFREG | 0o755, bb),
                       REF["Entry"]("dev/ttyS0", stat.S_IFCHR | 0o600, major=4, minor=64)]
            archive.write_bytes(REF["pack_newc"](entries))

            def drive(command, boot):
                serial_evidence(boot)
                self.assertEqual(Path(command[command.index("-initrd") + 1]), tmp / "evidence/initramfs.cpio")
                raw = (linux_raw(4) if boot.name.startswith("linux") else
                       keruba_raw(4, archive_size=archive.stat().st_size))
                (boot / "serial.log").write_bytes(raw)
                return raw, 0

            args = Namespace(out=tmp / "evidence", qemu=sys.executable, linux=linux, kernel=keruba,
                             archive=archive, cpus=4, accel="kvm", network=True)
            with (patch.dict(check.PROFILE, LINUX_SHA=sha256(linux.read_bytes()).hexdigest(),
                             BUSYBOX_SHA=sha256(bb).hexdigest()),
                  patch.dict(check.REFERENCE, drive_qemu=drive)):
                manifest = json.loads(check.run(args).read_bytes())
            self.assertEqual(manifest["result"], "pass")
            runs = manifest["observations"]
            self.assertEqual([r["run"] for r in runs], ["linux-1", "linux-2", "keruba-1", "keruba-2"])
            for run in runs:
                self.assertEqual(run["result"], "pass")
                self.assertEqual(set(run["logs"]), {"qemu-stderr.log", "result.json", "serial.log",
                                                   "serial-input.json", "serial-timing.json"})


if __name__ == "__main__":
    unittest.main()
