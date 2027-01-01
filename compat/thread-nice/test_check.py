# SPDX-License-Identifier: MIT
"""Check the four ordered observations of a glibc nice-threads run."""

from pathlib import Path
import re
import runpy
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
CASE, *STEPS = CHECK['CASES']['01']
PAYLOAD = CHECK['payload']


class NiceChecks(unittest.TestCase):
    def test_compiled_markers_and_recorded_linux_transcript(self):
        source = (HERE / 'pthread.c').read_text()
        self.assertEqual(re.findall(r'step\(\d+, "([^"]+)"\);', source), STEPS)
        self.assertIn(f'BEGIN {CASE}', source)
        self.assertIn(f'PASS {CASE}', source)
        evidence = HERE.parent / 'results/thread-nice-20270101/nice'
        for system in ('linux', 'keruba'):
            for cpu in ('a1', 'a4', 'x1', 'x4'):
                with self.subTest(system=system, cpu=cpu):
                    raw = (evidence / f'{system}-{cpu}.serial.bin').read_bytes()
                    PAYLOAD(raw, ['01'])

    def test_a_success_line_cannot_replace_a_step(self):
        prefix = 'KERUBA-PTHREAD 01 '
        events = [prefix + 'BEGIN ' + CASE]
        events += [prefix + f'STEP {i:02d} {step}' for i, step in enumerate(STEPS, 1)]
        events.append(prefix + 'PASS ' + CASE)
        for end in ('\n', '\r\n'):
            def encode(lines):
                return (end.join(lines) + end).encode('ascii')

            PAYLOAD(encode(events), ['01'])
            for i in range(len(events)):
                with self.assertRaises(ValueError):
                    PAYLOAD(encode(events[:i] + events[i + 1:]), ['01'])
                with self.assertRaises(ValueError):
                    PAYLOAD(encode(events[:i] + events[i: i + 1] + events[i:]), ['01'])
            with self.assertRaises(ValueError):
                PAYLOAD(encode(events).rstrip(), ['01'])


if __name__ == '__main__':
    unittest.main()
