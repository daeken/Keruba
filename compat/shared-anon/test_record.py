# SPDX-License-Identifier: MIT
import json
from pathlib import Path
import runpy
import shutil
import tempfile
import unittest

REC = runpy.run_path(str(Path(__file__).with_name('record.py')))
OUT = REC['OUT']


class ArchiveTests(unittest.TestCase):
    def test_replay_both_abis(self):
        reports = REC['evidence'](OUT)['runs']
        self.assertEqual([(row['arch'], row['cpus']) for row in reports], REC['RUNS'])
        self.assertEqual(sum(len(row['boots']) for row in reports), 16)

    def test_protocol_and_worker_evidence(self):
        data = (OUT / 'aarch64/4cpu-keruba-1.bin').read_bytes()
        for original, other in ((b'CASE cpus 4', b'CASE cpus 1'),
                                (b'CASE pshared 16', b'CASE pshared 15'),
                                (b'CASE requeue 1', b'FAIL requeue 83'),
                                (b'CASE join 16', b'CASE join 16\nSHARED v1 CASE join 16'),
                                (b'parked=3', b'parked=2'),
                                (b'outstanding_at_stop=0', b'outstanding_at_stop=1'),
                                (b'Keruba power down', b'Keruba disk shutdown errno=5\nKeruba power down')):
            with self.subTest(original=original):
                self.assertEqual(data.count(original), 1)
                with self.assertRaises((ValueError, REC['ARM']['ObservationError'])):
                    REC['observe'](data.replace(original, other), 'aarch64', 4, 'keruba')

    def test_summary_is_recomputed(self):
        with tempfile.TemporaryDirectory() as temp:
            folder = Path(temp) / 'archive'
            shutil.copytree(OUT, folder)
            manifest = folder / 'manifest.json'
            original = manifest.read_bytes()
            for field in ('command', 'kernel', 'count', 'launch', 'missing'):
                report = json.loads(original)
                group = report['runs'][-1]
                if field == 'command':
                    group['command'][group['command'].index('-smp') + 1] = '1'
                elif field == 'kernel':
                    group['inputs']['keruba'] = group['inputs']['linux']
                elif field == 'count':
                    group['boots'][0]['cases']['cpus'] = 1
                elif field == 'launch':
                    group['boots'][1]['qemu_status'] = 1
                else:
                    group['boots'].pop()
                manifest.write_text(json.dumps(report))
                with self.subTest(field=field), self.assertRaises((ValueError, IndexError)):
                    REC['evidence'](folder)
            manifest.write_bytes(original)
            file = folder / 'x86_64/4cpu-keruba-2.bin'
            file.write_bytes(file.read_bytes().replace(b'CASE join 16', b'CASE join 15'))
            with self.assertRaises(ValueError):
                REC['evidence'](folder)


if __name__ == '__main__':
    unittest.main()
