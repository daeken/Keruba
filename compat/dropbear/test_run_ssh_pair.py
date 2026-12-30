# SPDX-License-Identifier: MIT
"""Host checks for the SSH differential comparator."""

from contextlib import nullcontext
from pathlib import Path
import runpy
import signal
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

PAIR = runpy.run_path(str(Path(__file__).with_name("run-ssh-pair.py")))
QEMU = PAIR["DRIVER"]["qemu_command"]


class PairedTests(unittest.TestCase):
    def test_kernel_port_and_serial_path_are_the_only_launch_changes(self):
        linux = QEMU("qemu", Path("/linux"), "/private/archive", "/linux/serial", 1234)
        keruba = QEMU("qemu", Path("/keruba"), "/private/archive", "/keruba/serial", 2345)
        allowed = PAIR["launch_differences"](linux, keruba)
        self.assertEqual([item["option"] for item in allowed], ["-serial", "-netdev", "-kernel"])
        keruba[keruba.index("-initrd") + 1] = "/other/archive"
        with self.assertRaises(PAIR["RunError"]):
            PAIR["launch_differences"](linux, keruba)

    def test_public_or_unrestricted_forward_cannot_match_profile(self):
        linux = QEMU("qemu", Path("/linux"), "/private/archive", "/linux/serial", 1234)
        for source, exposed in (("127.0.0.1", "0.0.0.0"), ("restrict=on", "restrict=off")):
            keruba = [argument.replace(source, exposed) for argument in linux]
            with self.subTest(exposed=exposed), self.assertRaises(PAIR["RunError"]):
                PAIR["launch_differences"](linux, keruba)

    def test_pty_comparison_is_raw_and_reports_first_difference(self):
        raw = {name: b"" for name in PAIR["COMPARE_FILES"]}
        raw["ssh-pty-transcript.bin"] = b"out\r\n"
        other = {**raw, "ssh-pty-transcript.bin": b"out\n"}
        self.assertEqual(PAIR["compare_raw"](raw, raw), [])
        difference, = PAIR["compare_raw"](raw, other)
        self.assertEqual(difference["first_difference"], 3)
        self.assertEqual(difference["reference_byte"], "0d")
        self.assertEqual(difference["candidate_byte"], "0a")

    def test_hangup_does_not_start_another_boot(self):
        driver = PAIR["DRIVER"]
        pin = driver["M4"]["LINUX_IMAGE_SHA"]
        fixture = SimpleNamespace(archive_sha256=pin, archive_size=11)
        interrupt = driver["Interrupted"](signal.SIGHUP)
        execute = Mock(side_effect=interrupt)
        overrides = {
            "sha": Mock(return_value=pin),
            "checked_artifacts": Mock(return_value={}),
            "prepare_fixture": Mock(return_value=nullcontext(fixture)),
            "execute": execute,
        }
        manifest = {"boots": []}
        args = SimpleNamespace(linux=Path("/linux"), keruba=Path("/keruba"))
        with TemporaryDirectory() as out, patch.dict(driver, overrides):
            with self.assertRaises(driver["Interrupted"]):
                PAIR["run"](args, Path(out), manifest)
        execute.assert_called_once()
        self.assertEqual(manifest["boots"][0]["result"], "failure")


if __name__ == "__main__":
    unittest.main()
