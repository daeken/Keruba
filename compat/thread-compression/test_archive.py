# SPDX-License-Identifier: MIT
"""Check the historical consoles and keep the first rejection narrow."""

import gzip
import json
from pathlib import Path
import runpy
import unittest

A = runpy.run_path(str(Path(__file__).with_name('archive.py')))
ROOT = A['ROOT']


class RecordedCompression(unittest.TestCase):
    def test_replay(self):
        rows = A['review'](ROOT)
        self.assertEqual(sum(v['boots'] for v in rows.values() if v['outcome'] != 'pass'), 6)
        for name, row in rows.items():
            if name.startswith('first-'):
                self.assertEqual((row['boots'], row['outcome'], row['pair_runs'], row['work_overlap_ns']),
                                 (3, A['NO_PAIR'], 0, None))
            elif name.endswith('-1.json.gz'):
                self.assertEqual((row['pair_runs'], row['work_overlap_ns']), (0, 0))
            else:
                self.assertGreater(row['work_overlap_ns'], 0)

    def test_unrelated_errors_do_not_count_as_missing_overlap(self):
        data = json.loads(gzip.decompress((ROOT / 'first-aarch64-4.json.gz').read_bytes()))
        raw = data['consoles']['measured'].encode()
        for token in (b'K-ZLIB exit=0', b'Keruba SMP parked=3', b'omitted=0', b'Keruba power down'):
            with self.subTest(token=token):
                self.assertIn(token, raw)
                with self.assertRaises(ValueError):
                    A['first_refusal'](raw.replace(token, b'incomplete'), 4)

    def test_positive_slice_cannot_be_reported_as_the_old_failure(self):
        data = json.loads(gzip.decompress((ROOT / 'pilot-x86_64-4.json.gz').read_bytes()))
        with self.assertRaisesRegex(ValueError, 'expected the initial rejection'):
            A['first_refusal'](data['consoles']['keruba'].encode(), 4)

    def test_changed_report_disagrees_with_the_console(self):
        data = json.loads(gzip.decompress((ROOT / 'pilot-aarch64-4.json.gz').read_bytes()))
        data['report']['boots'][0]['work_overlap_ns'] += 1
        reference = json.loads((ROOT / 'references.json').read_bytes())['aarch64']
        with self.assertRaisesRegex(ValueError, 'changed boot observations'):
            A['replay'](data, 'pilot', 'aarch64', 4, reference)
