# SPDX-License-Identifier: MIT
"""Require the two complete ordered reports from the compiled workload."""

from pathlib import Path
import re
import runpy
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
PAYLOAD = CHECK['payload']


class SchedulingPolicy(unittest.TestCase):
    def test_exact_steps_from_the_c_program(self):
        source = (HERE / 'pthread.c').read_text()
        events = []
        for key, (name, *steps) in CHECK['CASES'].items():
            prefix = 'KERUBA-PTHREAD ' + key + ' '
            events.extend([prefix + 'BEGIN ' + name,
                           *(prefix + f'STEP {i:02d} {text}' for i, text in enumerate(steps, 1)),
                           prefix + 'PASS ' + name])
            self.assertIn(f'puts("{key} {name}");', source)
        reported = re.findall(r'^\s*step\((\d+), "([^"]+)"\);', source, re.M)
        self.assertEqual(reported, [(str(i), text) for _, *steps in CHECK['CASES'].values()
                                    for i, text in enumerate(steps, 1)])
        for ending in ('\r\n', '\n'):
            def check(lines):
                PAYLOAD((ending.join(lines) + ending).encode(), ['01', '02'])

            check(events)
            for i in range(len(events)):
                with self.assertRaises(ValueError):
                    check(events[:i] + events[i + 1:])
                with self.assertRaises(ValueError):
                    check(events[:i] + events[i:i+1] + events[i:])
            with self.assertRaises(ValueError):
                check(events + ['KERUBA-PTHREAD 02 FAIL'])
