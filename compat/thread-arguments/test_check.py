# SPDX-License-Identifier: MIT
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


class FutexArgumentChecks(unittest.TestCase):
    def test_full_crlf_and_selected_lf(self):
        payload(serial(CASES), tuple(CASES))
        payload(serial(('06', '02'), b'\n'), ('06', '02'))

    def test_reject_wrong_errno(self):
        output = serial(('03',)).replace(b'returned EFAULT', b'returned EAGAIN', 1)
        with self.assertRaisesRegex(ValueError, 'case 03'):
            payload(output, ('03',))

    def test_reject_missing_reordered_or_misnumbered_steps(self):
        raw = serial(('05',), b'\n')
        ready, begin, first, second, third, passed, end = raw.split(b'\n')
        for changed in (
            b'\n'.join((ready, begin, first, third, passed, end)),
            b'\n'.join((ready, begin, second, first, third, passed, end)),
            raw.replace(b'STEP 02', b'STEP 01'),
        ):
            with self.subTest(output=changed), self.assertRaisesRegex(ValueError, 'case 05'):
                payload(changed, ('05',))

    def test_reject_reordered_cases_failure_and_extra_markers(self):
        cases = ('01', '06')
        raw = serial(cases)
        for changed in (
            serial(cases[::-1]),
            raw.replace(b'PASS', b'FAIL', 1),
            raw + serial(('06',)),
            raw.rstrip(b'\r\n'),
        ):
            with self.subTest(output=changed), self.assertRaises(ValueError):
                payload(changed, cases)

    def test_reject_invalid_case_selection(self):
        for cases in ((), ('01', '01'), ('07',), '01'):
            with self.subTest(cases=cases), self.assertRaisesRegex(ValueError, 'select distinct'):
                payload(b'', cases)
