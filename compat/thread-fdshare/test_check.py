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
        lines.extend(f'{prefix}STEP {i:02d} {step}' for i, step in enumerate(steps, 1))
        lines.append(f'{prefix}PASS {name}')
    return newline.join(line.encode('ascii') for line in lines) + newline


class FdShareChecks(unittest.TestCase):
    def test_complete_and_selected_observations(self):
        payload(serial(tuple(CASES)), tuple(CASES))
        payload(serial(('06', '01'), b'\n'), ('06', '01'))

    def test_probe_and_checker_use_same_markers(self):
        source = Path(__file__).with_name('pthread.c').read_text()
        names = re.findall(r'\{ "(fdshare-[\w-]+)", \w+ \}', source)
        steps = re.findall(r'step\(\d+, "([^"]+)"\);', source)
        self.assertEqual(names, [name for name, *_ in CASES.values()])
        self.assertEqual(steps, [step for _, *steps in CASES.values() for step in steps])

    def test_reject_changed_observations(self):
        cases = tuple(CASES)
        raw = serial(cases)
        for original, replacement in (
            (b'private VM', b'shared VM'),
            (b'both high descriptors', b'one high descriptor'),
            (b'CLOSE_RANGE_UNSHARE', b'CLOSE_RANGE_CLOEXEC'),
            (b'both parent descriptors stayed open', b'the parent writer closed'),
            (b'returned ENOEXEC', b'returned ENOENT'),
            (b'after parent exit', b'before parent exit'),
        ):
            with self.subTest(original=original), self.assertRaises(ValueError):
                payload(raw.replace(original, replacement), cases)

    def test_reject_missing_failed_and_extra_markers(self):
        cases = ('02', '04')
        raw = serial(cases)
        lines = raw.split(b'\n')
        for changed in (
            b'\n'.join(line for line in lines if b'STEP 02' not in line),
            raw.replace(b' PASS ', b' FAIL ', 1),
            raw + lines[-2] + b'\n',
            raw.rstrip(b'\r\n'),
        ):
            with self.subTest(output=changed), self.assertRaises(ValueError):
                payload(changed, cases)

    def test_reject_wrong_order_and_invalid_case_selection(self):
        cases = ('05', '03')
        raw = serial(cases)
        for selection in (cases[::-1], ('05', '05'), (), ('07',), '05'):
            with self.subTest(selection=selection), self.assertRaises(ValueError):
                payload(raw, selection)


if __name__ == '__main__':
    unittest.main()
