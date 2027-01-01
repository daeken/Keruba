# SPDX-License-Identifier: MIT
from pathlib import Path
import re
import unittest

from check import CASES, payload


def serial(cases, newline=b'\r\n'):
    lines = ['fixture ready']
    for case in cases:
        name, *steps = CASES[case]
        prefix = f'KERUBA-PTHREAD {case} '
        lines.append(f'{prefix}BEGIN {name}')
        lines.extend(f'{prefix}STEP {index:02d} {step}' for index, step in enumerate(steps, 1))
        lines.append(f'{prefix}PASS {name}')
    return newline.join(line.encode('ascii') for line in lines) + newline


class ForkCapacityChecks(unittest.TestCase):
    def test_all_cases_and_subsets(self):
        payload(serial(tuple(CASES)), tuple(CASES))
        payload(serial(('04', '02'), b'\n'), ('04', '02'))

    def test_probe_and_checker_use_same_markers(self):
        source = Path(__file__).with_name('pthread.c').read_text()
        self.assertEqual(re.findall(r'\{ "(fork-capacity-[\w-]+)", \w+ \}', source),
                         [name for name, *_ in CASES.values()])
        self.assertEqual(re.findall(r'step\(\d+, "([^"]+)"\);', source),
                         [step for _, *steps in CASES.values() for step in steps])

    def test_reject_changed_or_incomplete_observations(self):
        cases = tuple(CASES)
        raw = serial(cases)
        for changed in (
            raw.replace(b'EMFILE', b'ENFILE', 1),
            raw.replace(b' PASS fork-capacity-lock\r\n', b' FAIL fork-capacity-lock\r\n'),
            raw.replace(b'02 STEP 02', b'02 STEP 01'),
            raw + b'KERUBA-PTHREAD 04 PASS fork-capacity-pthread\r\n',
            raw.rstrip(b'\r\n'),
        ):
            with self.subTest(output=changed), self.assertRaises(ValueError):
                payload(changed, cases)

    def test_reject_wrong_order_and_invalid_case_selection(self):
        cases = ('04', '02')
        raw = serial(cases)
        for selection in (cases[::-1], ('04', '04'), (), ('09',), '04'):
            with self.subTest(selection=selection), self.assertRaises(ValueError):
                payload(raw, selection)


if __name__ == '__main__':
    unittest.main()
