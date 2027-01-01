# SPDX-License-Identifier: MIT
"""Check exact ordered markers from the CPU interval timer fixture."""

from pathlib import Path
import re
import runpy
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
CASES = CHECK['CASES']
PAYLOAD = CHECK['payload']


def events(key):
    name, *steps = CASES[key]
    prefix = f'KERUBA-PTHREAD {key} '
    return [prefix + 'BEGIN ' + name,
            *(prefix + f'STEP {index:02d} {step}' for index, step in enumerate(steps, 1)),
            prefix + 'PASS ' + name]


class CpuIntervalTimers(unittest.TestCase):
    def test_exact_steps_from_the_c_program(self):
        source = (HERE / 'pthread.c').read_text()
        names = re.search(r'^static const char \*const names\[\] = \{([^}]+)\};', source, re.M)
        self.assertIsNotNone(names)
        self.assertEqual(re.findall(r'"([^"]+)"', names[1]), [case[0] for case in CASES.values()])
        reported = re.findall(r'^\s*step\((\d+), "([^"]+)"\);', source, re.M)
        expected = [(str(index), step) for key in ('01', '03')
                    for index, step in enumerate(CASES[key][1:], 1)]
        self.assertEqual(reported, expected)
        self.assertEqual(CASES['01'][1:], CASES['02'][1:])

    def test_all_cases_and_selected_case_accept_both_serial_endings(self):
        for ending in ('\n', '\r\n'):
            for keys in (tuple(CASES), ('02',), ('03', '01')):
                lines = ['guest output', *(line for key in keys for line in events(key))]
                PAYLOAD((ending.join(lines) + ending).encode(), keys)

    def test_incomplete_unordered_or_failed_reports_are_rejected(self):
        keys = tuple(CASES)
        report = [line for key in keys for line in events(key)]
        for index in range(len(report)):
            with self.subTest(marker=report[index]):
                for lines in (report[:index] + report[index + 1:],
                              report[:index] + report[index:index + 1] + report[index:]):
                    with self.assertRaises(ValueError):
                        PAYLOAD(('\n'.join(lines) + '\n').encode(), keys)
        for bad in ('\n'.join(report),
                    '\n'.join(report + ['KERUBA-PTHREAD 03 FAIL']) + '\n',
                    '\n'.join(report[:1] + report[2:3] + report[1:2] + report[3:]) + '\n'):
            with self.assertRaises(ValueError):
                PAYLOAD(bad.encode(), keys)
