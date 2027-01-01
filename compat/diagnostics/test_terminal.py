# SPDX-License-Identifier: MIT
"""Replay exact serial endings and selected diagnostic events from both builds."""
import hashlib
import json
from pathlib import Path
import runpy
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
ARCHIVE = HERE.parent / 'results/diagnostics-terminal-20270101.json'


class TerminalArchiveTests(unittest.TestCase):
    def test_old_false_clean_marker_and_current_outcomes(self):
        data = json.loads(ARCHIVE.read_bytes())
        self.assertEqual(data['schema'], 'keruba-diagnostic-terminal/1')
        self.assertEqual(data['before'], '47bf33e628ce50ad5ab741ee0975d1b438b1cf1c')
        self.assertEqual(data['after'], 'e06053e1351fa1427b8d7738544546dc6ecb9870')
        profiles = data['profiles']
        self.assertEqual(hashlib.sha256(json.dumps(profiles, sort_keys=True).encode()).hexdigest(),
                         'ea6756bc4c1ed82f2b79f01f0b09530781384bbbcc9d1263387f233dbd462f22')
        expected = {(arch, 'after', cpus, case) for arch in ('aarch64', 'x86_64')
                    for cpus in (1, 4) for case in CHECK['CASES']}
        expected.update((arch, 'before', 4, 'shutdown-failure') for arch in profiles)
        for row in data['boots']:
            record = row['diagnostic']
            arch, cpus, run, case = record['arch'], record['cpus'], row['run'], row['case']
            with self.subTest(arch=arch, cpus=cpus, run=run, case=case):
                self.assertIn((arch, run, cpus, case), expected)
                expected.remove((arch, run, cpus, case))
                CHECK['validate'](record, case, cpus)
                probe = case if case in CHECK['STEPS'] else CHECK['WRITE']
                kernel = run if probe == CHECK['WRITE'] else 'ram'
                self.assertEqual(record['kernel_sha256'], profiles[arch]['kernels'][kernel])
                self.assertEqual(row['status'], 'timeout' if case == 'blocked-read' else 0)
                self.assertRegex(row['diagnostic_sha256'], '^[0-9a-f]{64}$')
                raw = row['serial'].encode('ascii')
                self.assertEqual(hashlib.sha256(raw).hexdigest(), row['serial_sha256'])
                lines = raw.splitlines()
                self.assertEqual([s for s in lines if s.startswith(b'DIAG ')],
                                 [f'DIAG {probe} {step}'.encode() for step in CHECK['STEPS'][probe]])
                if case.endswith('-failure'):
                    self.assertEqual(record['devices']['flush']['errors'], 1)
                if run == 'before':
                    self.assertEqual(lines[-2:], [b'Keruba disk shutdown errno 5, offline check required',
                                                  b'Keruba power down'])
                    with self.assertRaisesRegex(ValueError, 'ambiguous shutdown failure'):
                        CHECK['check_terminal'](lines, case)
                else:
                    CHECK['check_terminal'](lines, case)
                if case == CHECK['WRITE']:
                    for stage in range(1, 6):
                        self.assertIn(f'Pass {stage}:', row['fsck'])
                    self.assertTrue(row['fsck'].strip().endswith('35/4096 blocks'))
        self.assertFalse(expected)


if __name__ == '__main__':
    unittest.main()
