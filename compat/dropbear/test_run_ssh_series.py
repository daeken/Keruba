# SPDX-License-Identifier: MIT
"""Offline checks for the bounded SSH series runner."""

import argparse
from pathlib import Path
import runpy
import tempfile
import unittest

SERIES = runpy.run_path(str(Path(__file__).with_name("run-ssh-series.py")))


class SeriesTests(unittest.TestCase):
    def test_session_bound(self):
        for count in (0, 31):
            with self.assertRaises(argparse.ArgumentTypeError):
                SERIES["count_arg"](str(count))
        self.assertEqual(SERIES["count_arg"]("30"), 30)

    def test_each_session_has_distinct_binary_input_and_declared_observables(self):
        first = SERIES["command_case"](1, 64)
        second = SERIES["command_case"](2, 64)
        self.assertNotEqual(first.input, second.input)
        self.assertTrue(first.input.endswith(b"\x00\xff\n"))
        self.assertEqual(first.stdout, b"stdout session-01\n" + first.input)
        self.assertEqual(first.stderr, b"stderr session-01 nofile=64\n")
        self.assertEqual(first.status, 37)

    def test_disconnects_are_required_before_shutdown(self):
        with tempfile.TemporaryDirectory() as scratch:
            serial = Path(scratch) / "serial.log"
            auth = (
                b"[3] Jan 1 Pubkey auth succeeded for 'root' with ssh-ed25519 key SHA256:fixture "
                b"from 10.0.2.2:50001\r\n"
            )
            stopped = b"[3] Jan 1 Exit (root) from <10.0.2.2:50001>: Disconnect received\r\n"
            poweroff = auth.replace(b"[3]", b"[9]").replace(b"50001", b"50002")
            serial.write_bytes(auth + stopped + poweroff)
            self.assertEqual(SERIES["check_children"](serial, 1),
                             {"authenticated": 2, "command_disconnects": 1})
            serial.write_bytes(auth + poweroff)
            with self.assertRaisesRegex(SERIES["RunError"], "0 exits"):
                SERIES["check_children"](serial, 1)


if __name__ == "__main__":
    unittest.main()
