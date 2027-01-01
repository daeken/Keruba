# SPDX-License-Identifier: MIT
import unittest

from check import CASES, payload


def serial(cases):
    lines = ['fixture ready']
    for case in cases:
        name, *steps = CASES[case]
        prefix = f'KERUBA-PTHREAD {case} '
        lines.append(f'{prefix}BEGIN {name}')
        lines.extend(f'{prefix}STEP {i:02d} {step}' for i, step in enumerate(steps, 1))
        lines.append(f'{prefix}PASS {name}')
    return ('\r\n'.join(lines) + '\r\n').encode('ascii')


class WakeChecks(unittest.TestCase):
    def test_complete_and_selected_observations(self):
        payload(serial(tuple(CASES)), tuple(CASES))
        payload(serial(('06', '02')).replace(b'\r\n', b'\n'), ('06', '02'))

    def test_reject_wrong_return_and_missing_mask_observation(self):
        cases = ('02', '05')
        raw = serial(cases)
        changed = raw.replace(b'returned EFAULT', b'returned zero')
        with self.assertRaisesRegex(ValueError, 'case 02'):
            payload(changed, cases)
        with self.assertRaisesRegex(ValueError, 'case 05'):
            payload(b'\n'.join(line for line in raw.split(b'\n') if b'disjoint' not in line), cases)

    def test_reject_wrong_order_failure_and_extra_markers(self):
        cases = ('01', '06')
        raw = serial(cases)
        for changed in (serial(cases[::-1]), raw.replace(b'PASS', b'FAIL', 1),
                        raw + b'KERUBA-PTHREAD 06 PASS private-wake-restored\r\n',
                        raw.rstrip(b'\r\n')):
            with self.subTest(output=changed), self.assertRaises(ValueError):
                payload(changed, cases)

    def test_reject_invalid_case_selection(self):
        for cases in ((), ('01', '01'), ('07',), '01'):
            with self.subTest(cases=cases), self.assertRaises(ValueError):
                payload(b'', cases)
