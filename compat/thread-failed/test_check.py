# SPDX-License-Identifier: MIT
import unittest

from check import CASES, payload


def serial(cases, newline=b'\r\n'):
    lines = ['fixture ready']
    for case in cases:
        name, *steps = CASES[case]
        prefix = f'KERUBA-PTHREAD {case} '
        lines.append(f'{prefix}BEGIN {name}')
        lines.extend(f'{prefix}STEP {number:02d} {step}' for number, step in enumerate(steps, 1))
        lines.append(f'{prefix}PASS {name}')
    return newline.join(line.encode('ascii') for line in lines) + newline


class FailedExecChecks(unittest.TestCase):
    def test_complete_and_selected_observations(self):
        payload(serial(tuple(CASES)), tuple(CASES))
        payload(serial(('05', '01'), b'\n'), ('05', '01'))

    def test_reject_wrong_errno_and_missing_observation(self):
        cases = ('03', '04')
        raw = serial(cases)
        malformed = raw.replace(b'returned ENOEXEC', b'returned ENOENT')
        with self.assertRaisesRegex(ValueError, 'case 03'):
            payload(malformed, cases)
        missing = b'\n'.join(line for line in raw.split(b'\n') if b'saw EOF' not in line)
        with self.assertRaisesRegex(ValueError, 'case 04'):
            payload(missing, cases)

    def test_reject_wrong_order_and_repetition(self):
        cases = ('02', '05')
        raw = serial(cases)
        lines = raw.split(b'\n')
        for changed in (serial(cases[::-1]),
                        b'\n'.join([*lines[:2], lines[3], lines[2], *lines[4:]]),
                        b'\n'.join([*lines[:3], lines[2], *lines[3:]]),
                        raw + lines[-2] + b'\n'):
            with self.subTest(output=changed), self.assertRaises(ValueError):
                payload(changed, cases)

    def test_reject_failure_and_truncated_marker(self):
        cases = ('01', '03')
        raw = serial(cases)
        for changed in (raw.replace(b' PASS ', b' FAIL ', 1), raw.rstrip(b'\r\n')):
            with self.subTest(output=changed), self.assertRaises(ValueError):
                payload(changed, cases)

    def test_reject_invalid_case_selection(self):
        for cases in ((), ('01', '01'), ('06',), '01', (['01'],)):
            with self.subTest(cases=cases), self.assertRaises(ValueError):
                payload(b'', cases)
