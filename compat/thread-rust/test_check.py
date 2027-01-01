# SPDX-License-Identifier: MIT
from pathlib import Path
import runpy
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
GOOD = (
    b'KERUBA-PTHREAD 01 BEGIN rust-scoped\n'
    b'KERUBA-PTHREAD 01 STEP 01 rust-scoped batches=3 workers=3 rounds=4 full=9 tls=9 checksum=12595410752\n'
    b'KERUBA-PTHREAD 01 PASS rust-scoped\n'
)


class ScopedRustTests(unittest.TestCase):
    def test_accepts_both_console_endings(self):
        self.assertEqual(CHECK['checksum'](), 12_595_410_752)
        for raw in (GOOD, GOOD.replace(b'\n', b'\r\n')):
            CHECK['payload'](raw, ('01',))

    def test_each_observation_and_exactly_one_completion(self):
        for token in (b'batches=3', b'workers=3', b'rounds=4', b'full=9', b'tls=9',
                      b'12595410752', b'STEP 01', b'BEGIN', b'PASS'):
            with self.subTest(token=token), self.assertRaises(ValueError):
                CHECK['payload'](GOOD.replace(token, b'wrong'), ['01'])
        for raw in (GOOD + GOOD, GOOD.rstrip(), GOOD.split(b'STEP')[0]):
            with self.assertRaises(ValueError):
                CHECK['payload'](raw, ['01'])
