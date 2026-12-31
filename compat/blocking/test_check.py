# SPDX-License-Identifier: MIT
"""Validate strict framing, boot failures and release-profile policies without QEMU."""

import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import check


def serial(guest="linux", separator=b"\r\n", *, observations=None, trailer=None):
    observations = check.EXPECTED if observations is None else observations
    terminal = b"[    1.234567] reboot: Power down" if guest == "linux" else b"Keruba power down"
    records = [b"boot message", check.BEGIN]
    records += [f"BLOCKING v1 CASE {case} {value}".encode() for case, value in observations.items()]
    records += [check.END, terminal if trailer is None else trailer, b""]
    return separator.join(records)


class ProtocolTests(unittest.TestCase):
    def test_exact_linux_and_keruba_boots(self):
        for guest, separator in (("linux", b"\r\n"), ("keruba", b"\n")):
            with self.subTest(guest=guest):
                self.assertEqual(check.parse_serial(serial(guest, separator), guest), check.EXPECTED)

    def test_unexpected_cases_duplicates_and_malformed_values_fail(self):
        full = serial()
        first = b"BLOCKING v1 CASE read_no_restart -4\r\n"
        second = b"BLOCKING v1 CASE read_restart 2\r\n"
        mutations = (
            full.replace(first, b""),
            full.replace(first, first * 2),
            full.replace(first + second, second + first),
            full.replace(first, first.replace(b"read_no_restart", b"unexpected")),
            full.replace(first, first.replace(b"-4", b"-04")),
            full.replace(first, first.replace(b"-4", b"9223372036854775808")),
            full.replace(first, first.replace(b"BLOCKING", b" BLOCKING")),
            full.replace(first, first + b"[    1.200000] unexpected diagnostic\r\n"),
            full.replace(check.BEGIN, check.BEGIN + b"\r\n" + check.BEGIN),
            full + check.END + b"\r\n",
            full.rstrip(b"\r\n"),
        )
        for altered in mutations:
            with self.subTest(altered=altered[:160]), self.assertRaises(check.ObservationError):
                check.parse_serial(altered, "linux")

    def test_powerdown_is_terminal_and_error_text_anywhere_fails(self):
        full = serial("keruba")
        for altered in (
            full.replace(b"Keruba power down", b"incorrect exit"),
            full + b"more output\r\n",
            full + b"Keruba power down\r\n",
            full.replace(check.END, check.END + b"\r\nKeruba disk shutdown errno 5"),
            b"Keruba init wait status 25344\r\n" + full,
            b"[    1.234567] Kernel panic - not syncing: test\r\n" + full,
            b"x" * check.SERIAL_LIMIT + full,
        ):
            with self.subTest(altered=altered[:160]), self.assertRaises(check.ObservationError):
                check.parse_serial(altered, "keruba")

    def test_guest_assertion_requires_valid_prefix_and_clean_powerdown(self):
        partial = {"read_no_restart": -4}
        failure = b"BLOCKING v1 FAIL read_restart 215"
        raw = serial("keruba", observations=partial).replace(check.END, failure)
        with self.assertRaisesRegex(check.ProbeFailure, "read_restart at probe.c:215"):
            check.parse_serial(raw, "keruba")
        for altered in (raw.replace(b"Keruba power down", b"bad terminal"),
                        raw.replace(b"read_no_restart", b"wrong_case")):
            with self.assertRaises(check.ObservationError) as error:
                check.parse_serial(altered, "keruba")
            self.assertNotIsInstance(error.exception, check.ProbeFailure)


class RunnerTests(unittest.TestCase):
    def test_only_default_keruba_has_the_shared_memory_exception(self):
        for guest, profile in (("linux", "initramfs"), ("linux", "server"), ("keruba", "server")):
            self.assertEqual(check.expected(guest, profile), check.EXPECTED)
        limited = check.expected("keruba", "initramfs")
        self.assertEqual(check.differences(check.EXPECTED, limited), {
            "shared_anon": {"expected": 0, "observed": -95},
        })
        self.assertEqual(check.expected("linux", "initramfs")["shared_anon"], 0)

    def test_failed_reference_cannot_be_a_keruba_mismatch(self):
        baseline = {"guest": "linux", "differences": {}}
        candidate = {"guest": "keruba", "differences": {}}
        diff = {"read_restart": {"expected": 2, "observed": -4}}
        self.assertEqual(check.classify([baseline, candidate], []), "pass")
        self.assertEqual(check.classify([baseline, {**candidate, "differences": diff}], []), "mismatch")
        self.assertEqual(check.classify([baseline, {"guest": "keruba", "probe_failure": "assert"}], []), "mismatch")
        self.assertEqual(check.classify([baseline, {"guest": "keruba", "error": "timeout"}], []), "observation-error")
        self.assertEqual(check.classify([{**baseline, "differences": diff}, candidate], []), "reference-error")
        self.assertEqual(check.classify([baseline, candidate], ["payload"]), "observation-error")

    def test_transport_rejects_stderr_exit_status_and_timeout_and_retains_bytes(self):
        raw = serial()
        for mode in ("passing", "stderr", "nonzero", "timeout"):
            with self.subTest(mode=mode), TemporaryDirectory() as temp:
                output = Path(temp) / "boot"

                def launch(argv, *, stdout, stderr, **_):
                    stdout.write(raw)
                    if mode == "stderr":
                        stderr.write(b"unexpected stderr\n")
                    if mode == "timeout":
                        raise subprocess.TimeoutExpired(argv, 60)
                    return subprocess.CompletedProcess(argv, 1 if mode == "nonzero" else 0)

                with patch.object(check.subprocess, "run", side_effect=launch):
                    info = check.boot(output, ["qemu-fixture"], "linux", 60)
                self.assertEqual("cases" in info, mode == "passing")
                self.assertEqual("error" in info, mode != "passing")
                self.assertEqual((output / "serial.log").read_bytes(), raw)
                self.assertEqual(info["logs"]["serial.log"], check.digest(output / "serial.log"))
                self.assertEqual(json.loads((output / "result.json").read_bytes()), info)

    def test_commands_use_read_only_server_disk_and_the_same_profile_on_both_kernels(self):
        for arch in check.ARCHES:
            for profile in check.PROFILES:
                with self.subTest(arch=arch, profile=profile):
                    args = ("qemu-fixture", Path("/kernel"), Path("/payload"), arch, profile, 4, None)
                    command = check.command(*args)
                    alternate = check.command(args[0], Path("/another-kernel"), *args[2:])
                    kernel = command.index("-kernel") + 1
                    alternate[kernel] = "/kernel"
                    self.assertEqual(command, alternate)
                    self.assertEqual(command[command.index("-smp") + 1], "4")
                    if profile == "server":
                        self.assertTrue(json.loads(command[command.index("-blockdev") + 1])["read-only"])
                        self.assertNotIn("-initrd", command)
                        self.assertIn("rootfstype=ext4 ro init=/sbin/init", command[command.index("-append") + 1])
                    else:
                        self.assertEqual(command[command.index("-initrd") + 1], "/payload")
                        self.assertIn("rdinit=/init", command[command.index("-append") + 1])


if __name__ == "__main__":
    unittest.main()
