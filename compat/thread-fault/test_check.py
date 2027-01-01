# SPDX-License-Identifier: MIT
"""Exercise the permission-fault marker contract against its C source."""

from pathlib import Path
import re
import runpy
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))


class ThreadFault(unittest.TestCase):
    def test_signal_address_reason_and_sibling_state_are_required(self):
        source = (HERE / 'pthread.c').read_text()
        steps = re.findall(r'^\s*step\((\d+), "([^"]+)"\);', source, re.M)
        names = re.search(r'const names\[\] = \{([^}]+)\}', source)
        self.assertEqual(len(steps), 3)
        keys = tuple(CHECK['CASES'])
        lines = []
        for key, name in zip(keys, re.findall(r'"([^"]+)"', names[1]), strict=True):
            p = f'KERUBA-PTHREAD {key} '
            lines.extend([p + 'BEGIN ' + name,
                          *(p + f'STEP {int(i):02} {message}' for i, message in steps),
                          p + 'PASS ' + name])
        for ending in ('\n', '\r\n'):
            raw = (ending.join(lines) + ending).encode()
            CHECK['payload'](raw, keys)
            for word in (b'SIGSEGV', b'SEGV_ACCERR', b'original byte', b'PASS'):
                with self.assertRaises(ValueError):
                    CHECK['payload'](raw.replace(word, b'other', 1), keys)
