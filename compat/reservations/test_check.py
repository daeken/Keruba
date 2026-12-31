# SPDX-License-Identifier: MIT
"""Check the reservation suite's framing and shared paired-runner integration."""

from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import runpy
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

WRAPPER = runpy.run_path(str(Path(__file__).with_name("check.py")))
PAIRED, SUITE = WRAPPER["PAIRED"], WRAPPER["SUITE"]


def serial(guest, cases=None):
    cases = SUITE.cases if cases is None else cases
    terminal = b"[    1.234567] reboot: Power down" if guest == "linux" else b"Keruba power down"
    return b"\r\n".join([
        b"boot message", SUITE.prefix + b"BEGIN",
        *(SUITE.prefix + f"CASE {case} {value}".encode() for case, value in cases.items()),
        SUITE.prefix + b"END", terminal, b"",
    ])


class ReservationTests(unittest.TestCase):
    def test_identical_expectations_and_separate_protocol(self):
        parse = PAIRED["parse_serial"]
        for guest in ("linux", "keruba"):
            for profile in ("initramfs", "server"):
                with self.subTest(guest=guest, profile=profile):
                    expected = PAIRED["expected"](guest, profile, suite=SUITE)
                    self.assertEqual(parse(serial(guest), guest, suite=SUITE), expected)
                    self.assertEqual(expected["reserve_96_mib"], 96)
                    self.assertEqual(expected["adjacent_33"], 33)
                    self.assertEqual(expected["spaced_33"], 33)
                    with self.assertRaises(PAIRED["ObservationError"]):
                        parse(serial(guest), guest)
        self.assertEqual(len(SUITE.cases), 8)
        self.assertEqual(len(PAIRED["EXPECTED"]), 34)
        self.assertEqual(PAIRED["SCHEMA"], "keruba-blocking-observation/1")
        self.assertEqual(PAIRED["expected"]("keruba", "initramfs")["shared_anon"], -95)

    def test_reordered_records_missing_markers_and_shutdown_errors_fail(self):
        parse = PAIRED["parse_serial"]
        raw = serial("keruba")
        first = SUITE.prefix + b"CASE reserve_96_mib 96\r\n"
        second = SUITE.prefix + b"CASE adjacent_33 33\r\n"
        for altered in (
            raw.replace(first, first * 2),
            raw.replace(first + second, second + first),
            raw.replace(first, b""),
            raw.replace(SUITE.prefix + b"END\r\n", b""),
            raw.replace(b"Keruba power down", b"Keruba disk shutdown errno 5\r\nKeruba power down"),
            raw.replace(b"Keruba power down\r\n", b""),
        ):
            with self.subTest(altered=altered[:160]), self.assertRaises(PAIRED["ObservationError"]):
                parse(altered, "keruba", suite=SUITE)

    def test_assertion_uses_reservation_protocol_and_requires_clean_shutdown(self):
        parse = PAIRED["parse_serial"]
        raw = serial("keruba", {"reserve_96_mib": 96}).replace(
            SUITE.prefix + b"END", SUITE.prefix + b"FAIL adjacent_33 126",
        )
        with self.assertRaisesRegex(PAIRED["ProbeFailure"], "adjacent_33 at probe.c:126"):
            parse(raw, "keruba", suite=SUITE)
        with self.assertRaises(PAIRED["ObservationError"]) as error:
            parse(raw.replace(b"Keruba power down", b"unexpected exit"), "keruba", suite=SUITE)
        self.assertNotIsInstance(error.exception, PAIRED["ProbeFailure"])

    def test_wrapper_uses_the_reservation_manifest_and_inputs(self):
        with TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            linux, keruba, payload = (root / name for name in ("linux", "keruba", "payload"))
            for source in (linux, keruba, payload):
                source.write_text(source.name)
            out = root / "run"
            captured = []

            def boot(directory, argv, guest, timeout, *, suite):
                self.assertIs(suite, SUITE)
                self.assertEqual(argv[argv.index("-initrd") + 1], str(payload))
                self.assertEqual(timeout, 60)
                captured.append(directory.name)
                cases = PAIRED["parse_serial"](serial(guest), guest, suite=suite)
                return {"guest": guest, "cases": cases, "qemu_status": 0}

            real_tools = PAIRED["arm_tools"]()
            arm_tools = {**real_tools, "LINUX_IMAGE_SHA": PAIRED["digest"](linux)}
            helpers = {"boot": boot, "arm_tools": lambda: arm_tools}
            with patch.dict(PAIRED["run"].__globals__, helpers), redirect_stdout(io.StringIO()):
                status = WRAPPER["main"]([
                    "run", "--arch", "aarch64", "--profile", "initramfs", "--out", str(out),
                    "--payload", str(payload), "--linux", str(linux), "--keruba", str(keruba),
                    "--qemu", sys.executable, "--boots", "1",
                ])
            self.assertEqual(status, 0)
            self.assertEqual(captured, ["linux-1", "keruba-1"])
            manifest = json.loads((out / "manifest.json").read_bytes())
            self.assertEqual(manifest["schema"], SUITE.schema)
            self.assertEqual(manifest["result"], "pass")
            for result in manifest["boots"]:
                self.assertEqual(result["cases"], SUITE.cases)
                self.assertEqual(result["differences"], {})


if __name__ == "__main__":
    unittest.main()
