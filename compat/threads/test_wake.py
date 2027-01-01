# SPDX-License-Identifier: MIT
"""Recheck the protected private wake failures and unchanged paired fixtures."""
from dataclasses import replace
import json
import runpy
import unittest

from compat.threads import record

PROBE = runpy.run_path(str(record.HERE.parent / 'thread-wake/check.py'))
FAILURES = {
    '01': 'line=145 result=-1 errno=14 wake(word, FUTEX_WAKE_PRIVATE, 0)',
    '04': 'line=211 result=-1 errno=14 wake(destination, operation, 1)',
    '05': 'line=208 result=-1 errno=14 wake(destination, FUTEX_WAKE_BITSET_PRIVATE, 2)',
}


class PrivateWakeTests(unittest.TestCase):
    def test_before_private_wake_fix(self):
        # The earlier robust list comparison used the same e025172 images.
        current = record.WAKE
        old = record.ROBUST
        inputs = {arch: dict(pins, keruba_sha256=old.inputs[arch]['keruba_sha256'])
                  for arch, pins in current.inputs.items()}
        suite = replace(current, inputs=inputs)
        report = json.loads((suite.result / 'initial.json').read_bytes())
        self.assertEqual(report['schema'], 'keruba-pthread-wake-initial/1')
        self.assertEqual(report['keruba_revision'], old.revision)
        self.assertEqual(report['cases'], dict(suite.cases))
        observations = []
        for case, (name, *steps) in PROBE['CASES'].items():
            prefix = f'KERUBA-PTHREAD {case} '
            observations.append(f'{prefix}BEGIN {name}')
            if case in ('04', '05'):
                observations.append(f'{prefix}STEP 01 {PROBE["REQUEUED"]}')
            if case in FAILURES:
                observations.append(f'{prefix}FAIL {FAILURES[case]}')
            else:
                observations.extend(f'{prefix}STEP {i:02d} {step}' for i, step in enumerate(steps, 1))
                observations.append(f'{prefix}PASS {name}')
        expected = [int(case in FAILURES) for case in suite.cases]
        boots = report['boots']
        paths = set()
        for key, arch, cpus, system in record.profiles():
            if system != 'keruba':
                continue
            with self.subTest(key=key):
                row = boots[key]
                record.check_launch(row['launch'], arch, cpus, system, suite=suite)
                self.assertIs(type(row['qemu_status']), int)
                self.assertEqual(row['qemu_status'], 0)
                for kind in ('serial', 'stderr'):
                    path = suite.result / 'initial' / f'{key}.{kind}.bin'
                    paths.add(path)
                    self.assertEqual(record.sha(path.read_bytes()), row[kind + '_sha256'])
                self.assertEqual(row['stderr_sha256'], record.sha(b''))
                raw = (suite.result / 'initial' / f'{key}.serial.bin').read_bytes()
                result = record.BASE['observe'](raw, system, arch, suite.cases)
                self.assertEqual(row['exits'], expected)
                self.assertEqual(result, [(case, rc, rc == 0) for case, rc in
                                          zip(suite.cases, expected, strict=True)])
                lines = raw.splitlines()
                self.assertEqual([line for line in lines if line.startswith(b'KERUBA-PTHREAD ')],
                                 [line.encode() for line in observations])
                self.assertEqual(lines[-1], b'Keruba power down')
                shutdown = lines[lines.index(b'K-THREADS done') + 1:-1]
                counters = record.BASE['ARM']['REF'].check_keruba_shutdown(shutdown, cpus)
                self.assertEqual(counters['parked'], row['parked_workers'])
        self.assertEqual(len(boots), 4)
        self.assertEqual(paths, set((suite.result / 'initial').iterdir()))

    def test_private_wake_matches_linux(self):
        suite = record.WAKE
        self.assertEqual(suite.revision, '91cf06803725716a61e2082a81124627c53f808b')
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        for key, *_ in record.profiles():
            raw = (suite.result / 'wake' / f'{key}.serial.bin').read_bytes()
            PROBE['payload'](raw, tuple(suite.cases))


if __name__ == '__main__':
    unittest.main()
