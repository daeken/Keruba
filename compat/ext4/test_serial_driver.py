#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Exercise the disk shell driver through ordinary host pipes."""
from pathlib import Path
import sys
import tempfile
import unittest

import test_root


# The simulated UART emits status across two writes. Any queued exit before
# the complete line would let init power off with output still pending.
GUEST = r"""
import os, select, sys
os.write(1, b'keruba$ ')
received = b''
while not received.endswith(b'echo ROOT-STATUS:$?\n'):
    received += os.read(0, 1)
os.write(1, b'command\r\nROOT-TEST-PASS\r\nkeruba$ echo ROOT-STATUS:$?\r\nROOT-STATUS:' + sys.argv[1].encode())
if select.select([0], [], [], .02)[0]:
    sys.exit(4)
os.write(1, b'\r\nkeruba$ ')
received += os.read(0, 5)
if received != bytes.fromhex(sys.argv[2]):
    sys.exit(5)
os.write(1, b'exit\r\nreboot: Power down\r\n')
"""


class SerialDriver(unittest.TestCase):
    def drive(self, status):
        steps = ["echo example", "sync"]
        with tempfile.TemporaryDirectory() as name:
            log = Path(name) / 'serial'
            cmd = [sys.executable, '-B', '-c', GUEST, str(status), test_root.shell_input(steps).hex()]
            test_root.boot(cmd, steps, log, log.with_suffix('.err'), 5)
            self.assertEqual(log.read_bytes().count(b'ROOT-STATUS:0\r\n'), 1)

    def test_wait_for_status_before_requesting_poweroff(self):
        self.drive(0)

    def test_nonzero_status_still_fails_after_clean_poweroff(self):
        with self.assertRaisesRegex(RuntimeError, 'QEMU status 0'):
            self.drive(12)


if __name__ == '__main__':
    unittest.main()
