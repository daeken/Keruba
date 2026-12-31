# SPDX-License-Identifier: MIT
from pathlib import Path
import runpy
import unittest

validate = runpy.run_path(str(Path(__file__).with_name('inotify_probe.py')))['validate']
PASS = b'KERUBA-INOTIFY-PASS\r\n'
END = b'Keruba power down\n'
LINUX = b'[    2.123456] reboot: Power down\r\n'


class WatchTranscript(unittest.TestCase):
    def test_requires_one_pass_with_the_right_shutdown(self):
        validate(PASS + END, 0, linux=False)
        validate(PASS + LINUX, 0, linux=True)
        for data in (b'', PASS, END, PASS + LINUX, PASS * 2 + END, PASS + END + b'other'):
            with self.subTest(data=data), self.assertRaises(ValueError):
                validate(data, 0, linux=False)
        with self.assertRaises(ValueError):
            validate(PASS + END, 0, linux=True)

    def test_prior_failure_survives_powerdown(self):
        for error in (b'Keruba disk shutdown errno 5, shared writeback failed, offline check required', b'Keruba panic',
                      b'inotify probe failed: proc_missing', b'Kernel panic - not syncing'):
            with self.subTest(error=error), self.assertRaises(ValueError):
                validate(PASS + error + b'\n' + END, 0, linux=False)
        with self.assertRaises(ValueError):
            validate(PASS + END, 1, linux=False)
        with self.assertRaises(ValueError):
            validate(PASS + END, 0, linux=False, stderr=b'unexpected')
