# SPDX-License-Identifier: MIT
from pathlib import Path
import re
import runpy
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))


class FloatingPointTests(unittest.TestCase):
    def test_each_marker_from_the_program_is_required(self):
        source = (HERE / 'pthread.c').read_text()
        lines = re.findall(r'dprintf\(1, "(KERUBA-PTHREAD [^"\\]+)\\n"', source)
        self.assertEqual(len(lines), 5)
        for ending in ('\n', '\r\n'):
            raw = (ending.join(lines) + ending).encode()
            CHECK['payload'](raw, ['01'])
            for line in lines:
                with self.subTest(line=line), self.assertRaises(ValueError):
                    CHECK['payload'](raw.replace(line.encode(), b''), ['01'])
