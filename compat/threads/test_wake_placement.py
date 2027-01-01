# SPDX-License-Identifier: MIT
"""Replay the unrestricted Linux wake observation and the CPU placement controls."""
from collections import Counter
from dataclasses import replace
import gzip
import json
import re
import unittest

from compat.threads import record


ROOT = record.PLACED_WAKE.result / 'reference'
DIGEST = '0e8f197bdb3a512f0e1fa7893b0ef91238d5d2adeaf3f48cc66f6bc882ea7eac'


class ReferenceWakeTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manifest = (ROOT / 'manifest.json').read_bytes()
        cls.report = json.loads(cls.manifest)

    def recording(self, name):
        boot = self.report['boots'][name]
        source = boot['source']
        pins = self.report['sources'][source]
        self.assertEqual(record.sha((ROOT / f'{source}.c').read_bytes()), pins['source_sha256'])
        arch = 'x86_64'
        cases = record.WAKE.cases if name == 'unbound' else {'05': record.WAKE.cases['05']}
        suite = replace(record.WAKE, cases=cases, inputs={arch: {**record.WAKE.inputs[arch], **pins}})
        record.check_launch(boot['launch'], arch, 4, 'linux', suite=suite)
        self.assertEqual(boot['qemu_status'], 0)
        self.assertEqual(boot['stderr_sha256'], record.sha(b''))
        raw = gzip.decompress((ROOT / f'{name}.serial.gz').read_bytes())
        self.assertEqual(record.sha(raw), boot['serial_sha256'])
        self.assertIn(record.REDACTION, raw)
        seen = record.BASE['observe'](raw, 'linux', arch, cases)
        self.assertEqual({key: rc for key, rc, _ in seen}, boot['exits'])
        return raw.decode('ascii').splitlines()

    def test_original_and_first_instrumented_run_both_failed(self):
        self.assertEqual(record.sha(self.manifest), DIGEST)
        self.assertEqual(self.report['reference'], record.LINUX)
        self.assertEqual(self.report['sources']['unbound']['disk_sha256'],
                         record.WAKE.inputs['x86_64']['disk_sha256'])
        for name, failure in [
            ('unbound', 'line=211 result=0 errno=0 wake(destination, operation, 1)'),
            ('observe', 'line=212 result=1 errno=0 wake(source, FUTEX_WAKE_PRIVATE, 0)'),
        ]:
            with self.subTest(name=name):
                lines = self.recording(name)
                self.assertEqual([line for line in lines if ' FAIL ' in line],
                                 ['KERUBA-PTHREAD 05 FAIL ' + failure])
                self.assertEqual(self.report['boots'][name]['exits']['05'], 1)
                if name == 'observe':
                    self.assertTrue(any(line.startswith('OBSERVE miss n=4 ') and
                                        'source=1 retry=0 waiter=0 error=0' in line for line in lines))

    def test_six_thousand_comparisons(self):
        source_wakes = Counter()
        for run, expected in enumerate(((23, 42, 0, 0), (39, 50, 0, 0), (15, 48, 0, 0)), 1):
            lines = self.recording(f'measure-{run}')
            actions = [line for line in lines if line.startswith('OBSERVE ')]
            index = 0
            for mode, misses in enumerate(expected):
                ids = set()
                for _ in range(misses):
                    match = re.fullmatch(
                        r'OBSERVE miss n=(\d+) late=(\d+) at_move_us=(\d+) before_us=(\d+) '
                        r'after_us=(\d+) first=(\d+) source=(\d+) retry=0 later=0 waiter=0 '
                        r'error=0 joined_us=(\d+)', actions[index])
                    self.assertIsNotNone(match)
                    n, late, moved, before, after, first, source, joined = map(int, match.groups())
                    self.assertEqual(late, mode)
                    self.assertTrue(n < 500 and n not in ids)
                    ids.add(n)
                    self.assertTrue(6_000_000 >= moved >= before >= after >= joined > 5_000_000)
                    self.assertEqual(first + source, 1)
                    source_wakes['early' if first else 'after'] += 1
                    index += 1
                self.assertEqual(actions[index], f'OBSERVE total=500 missed={misses} late={mode}')
                index += 1
            self.assertEqual(index, len(actions))
            self.assertEqual(sum(line.startswith('KERUBA-PTHREAD 05 STEP 03 ') for line in lines), 2000)
            self.assertEqual(self.report['boots'][f'measure-{run}']['exits'], {'05': 0})
        self.assertEqual(source_wakes, {'early': 85, 'after': 132})

    def test_current_placement_and_poweroff(self):
        suite = record.PLACED_WAKE
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        boots = json.loads((suite.result / 'wake-placed.json').read_bytes())['boots']
        self.assertEqual(boots['keruba-x4']['smp']['outstanding_at_stop'], 1)
        self.assertEqual([cpu['drained_tid'] for cpu in boots['keruba-x4']['smp']['per_cpu']
                          if 'drained_tid' in cpu], [1])


if __name__ == '__main__':
    unittest.main()
