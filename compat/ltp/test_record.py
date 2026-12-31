# SPDX-License-Identifier: MIT
"""The first run is a historical record. Test it without starting QEMU."""
import json
import lzma
from pathlib import Path
import runpy
import unittest

HERE = Path(__file__).resolve().parent
R = runpy.run_path(str(HERE / 'record.py'))
FIRST = HERE.parent / 'results/ltp-20260930/first'


class Record(unittest.TestCase):
    def test_saved_attempts_are_replayable(self):
        summary = R['review'](FIRST)
        self.assertEqual(summary['aarch64']['comparison'],
                         {'both-pass': 6, 'keruba-broken': 75, 'reference-skip': 1})
        self.assertEqual(summary['x86_64']['comparison'], {'both-pass': 7, 'keruba-broken': 75})
        for group in summary.values():
            for system in R['SYSTEMS']:
                self.assertEqual(sum(group[system].values()), 82)

    def test_refuse_overwrite(self):
        with self.assertRaisesRegex(ValueError, 'will not replace'):
            R['save'](FIRST, ())

    def test_replay_rejects_missing_or_changed_attempts(self):
        group = R['read'](FIRST / 'manifest.json')['platforms']['aarch64']
        cases = json.loads(lzma.decompress((FIRST / 'aarch64-keruba.json.xz').read_bytes()))

        def replay(rows):
            return R['replay'](group['kernels']['keruba'], group['fixture'], rows)

        with self.assertRaisesRegex(ValueError, 'missing'):
            replay(cases[:-1])
        with self.assertRaisesRegex(ValueError, 'duplicated'):
            replay([cases[1], *cases[1:]])
        with self.assertRaisesRegex(ValueError, 'wrong launch'):
            replay([dict(cases[0], command=cases[1]['command']), *cases[1:]])
        for key in ('serial', 'stderr'):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, 'changed evidence'):
                replay([{**cases[0], key: R['pack'](b'changed')}, *cases[1:]])
        cases[0]['capture']['observation']['outcome'] = 'pass'
        with self.assertRaisesRegex(ValueError, 'changed evidence'):
            replay(cases)


if __name__ == '__main__':
    unittest.main()
