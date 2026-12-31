# SPDX-License-Identifier: MIT
"""Regressions for the opt-in Linux TCG batch comparison."""

from argparse import Namespace
from copy import deepcopy
from hashlib import sha256
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import check_busybox as busybox
import check_smoke as smoke
from linux_tcg_serial import without_calibration_lines
from test_check_busybox import ARCHIVE_SIZE, ENTRY, OBSERVED, keruba_raw, linux_raw, serial_evidence
from test_check_smoke import LINUX_BOOT, LINUX_OFF

CALIBRATION = b"[    1.732618] tsc: Refined TSC clocksource calibration: 999.994 MHz\r\n"
CLOCKSOURCE = (b"[    1.736658] clocksource: tsc: mask: 0xffffffffffffffff "
               b"max_cycles: 0x1cd422f1293, max_idle_ns: 881590485101 ns\r\n")
SWITCH = b"[    1.743221] clocksource: Switched to clocksource tsc\r\n"
MESSAGES = CALIBRATION + CLOCKSOURCE + SWITCH
FIRST = b"first\r\n"
LAST = b"last\r\n"


class CalibrationLines(unittest.TestCase):
    def test_only_first_of_each_recognized_line_inside_batch_is_removed(self):
        boot = CALIBRATION
        shutdown = SWITCH
        raw = boot + FIRST + CALIBRATION + CALIBRATION + b"bytes\r\n" + CLOCKSOURCE + SWITCH + LAST + shutdown
        expected = boot + FIRST + CALIBRATION + b"bytes\r\n" + LAST + shutdown
        self.assertEqual(without_calibration_lines(raw, FIRST, LAST), expected)
        self.assertEqual(without_calibration_lines(FIRST + SWITCH + CALIBRATION + LAST, FIRST, LAST),
                         FIRST + CALIBRATION + LAST)

    def test_near_matches_embedded_lines_and_missing_boundaries_stay_intact(self):
        for line in (
            SWITCH.replace(b" tsc\r\n", b" tsc-early\r\n"),
            SWITCH.replace(b" tsc\r\n", b" tsc extra\r\n"),
            SWITCH.partition(b"] ")[2],
            CLOCKSOURCE.replace(b"0xffffffffffffffff", b"0x1234"),
            CALIBRATION.replace(b"999.994 MHz", b"0.99 MHz"),
            b"payload\r" + SWITCH,
            SWITCH.rstrip(b"\r\n"),
        ):
            raw = FIRST + line + LAST
            with self.subTest(line=line):
                self.assertEqual(without_calibration_lines(raw, FIRST, LAST), raw)
        for raw in (FIRST + FIRST + MESSAGES + LAST, FIRST + MESSAGES + LAST.rstrip(b"\n"),
                    LAST + MESSAGES + FIRST):
            with self.subTest(raw=raw):
                self.assertEqual(without_calibration_lines(raw, FIRST, LAST), raw)


class TcgComparisons(unittest.TestCase):
    def test_linux_smp_filters_only_when_explicit_and_still_checks_payload_transport(self):
        first, newline, rest = smoke.SMP_OUTPUT.partition(b"\n")
        raw = LINUX_BOOT + first + newline + MESSAGES + rest + LINUX_OFF
        with self.assertRaises(smoke.SmokeError):
            smoke.check_linux_smp(raw, 2)
        self.assertEqual(smoke.check_linux_smp(raw, 2, tcg_diagnostics=True)["online"], 2)
        for altered in (raw.replace(b"smp-context-ok", b"corrupt"), raw + SWITCH,
                        raw.replace(SWITCH, b"[    1.743221] clocksource: Switched to clocksource hpet\r\n"),
                        raw.replace(b"2 CPUs", b"3 CPUs")):
            with self.subTest(altered=altered), self.assertRaises(smoke.SmokeError):
                smoke.check_linux_smp(altered, 2, tcg_diagnostics=True)

    def test_linux_busybox_filters_only_batch_bytes_and_preserves_raw_evidence(self):
        with TemporaryDirectory() as directory:
            boot = Path(directory)
            serial_evidence(boot)
            options = dict(guest="linux", cpus=4, archive_bytes=ARCHIVE_SIZE, entry=ENTRY, expected=OBSERVED)
            raw = linux_raw(4).replace(busybox.BEGIN, busybox.BEGIN + MESSAGES)
            capture = boot / "serial.log"
            capture.write_bytes(raw)
            with self.assertRaisesRegex(busybox.ObservationError, "unframed"):
                busybox.validate_boot(boot, raw, 0, **options)
            self.assertEqual(busybox.validate_boot(boot, raw, 0, tcg_diagnostics=True, **options), OBSERVED)
            self.assertEqual(capture.read_bytes(), raw)

            anchor = busybox.REFERENCE["INTERACTIVE_START"] + b"\r\n"
            terminal = raw.replace(anchor, anchor + MESSAGES)
            with self.assertRaisesRegex(busybox.RunError, "interactive: transcript_hex"):
                busybox.validate_boot(boot, terminal, 0, tcg_diagnostics=True, **options)

            keruba = keruba_raw(4).replace(busybox.BEGIN, busybox.BEGIN + MESSAGES)
            with self.assertRaisesRegex(busybox.ObservationError, "unframed"):
                busybox.validate_boot(boot, keruba, 0, tcg_diagnostics=True, **{**options, "guest": "keruba"})

    def test_diagnostic_mode_cannot_be_enabled_for_kvm(self):
        args = Namespace(accel="kvm", tcg_diagnostics=True)
        with self.assertRaisesRegex(smoke.SmokeError, "requires --accel tcg"):
            smoke.run_suite(args, Path("unused"))
        with self.assertRaisesRegex(busybox.RunError, "requires --accel tcg"):
            busybox.run(args)

    def test_runner_distinguishes_reference_error_from_keruba_mismatch(self):
        wrong = deepcopy(OBSERVED)
        wrong["cases"]["busybox-false"]["status"] = ["exit", 0]
        for broken_reference in (True, False):
            with self.subTest(broken_reference=broken_reference), TemporaryDirectory() as directory:
                root = Path(directory)
                linux, keruba, archive = (root / name for name in ("linux", "keruba", "archive"))
                for path in (linux, keruba, archive):
                    path.write_bytes(path.name.encode())

                def drive(_command, boot):
                    serial_evidence(boot)
                    if boot.name.startswith("linux"):
                        raw = linux_raw(4, wrong if broken_reference else OBSERVED)
                        raw = raw.replace(busybox.BEGIN, busybox.BEGIN + MESSAGES)
                    else:
                        raw = keruba_raw(4, OBSERVED if broken_reference else wrong, archive.stat().st_size)
                    (boot / "serial.log").write_bytes(raw)
                    return raw, 0

                args = Namespace(out=root / "capture", qemu=sys.executable, linux=linux, kernel=keruba,
                                 archive=archive, cpus=4, accel="tcg", tcg_diagnostics=True, network=False)
                with (patch.dict(busybox.PROFILE, LINUX_SHA=sha256(linux.read_bytes()).hexdigest()),
                      patch.dict(busybox.REFERENCE, drive_qemu=drive),
                      patch.object(busybox, "archive_entry", return_value=ENTRY),
                      self.assertRaisesRegex(busybox.RunError, "reference-error" if broken_reference else "mismatch")):
                    busybox.run(args)
                manifest = json.loads((args.out / "manifest.json").read_bytes())
                self.assertEqual(manifest["schema"], "keruba-m4-x86-tcg-diagnostic/1")
                expected = (["reference-error"] * 2 + ["reference-unavailable"] * 2 if broken_reference
                            else ["pass"] * 2 + ["mismatch"] * 2)
                self.assertEqual([run["result"] for run in manifest["observations"]], expected)
                self.assertIn(MESSAGES, (args.out / "linux-1/serial.log").read_bytes())


if __name__ == "__main__":
    unittest.main()
