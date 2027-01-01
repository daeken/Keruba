# SPDX-License-Identifier: MIT
"""Check the observations from the diskless QEMU comparison and monitor shutdown."""

from collections import Counter
import gzip
import hashlib
import json
from pathlib import Path
import runpy
import unittest


HERE = Path(__file__).resolve().parent
Q = runpy.run_path(str(HERE / 'monitor_exit.py'))
ROOT = HERE.parent / 'results/thread-steady-20270101'
IDLE = '383c797a4ba29fa26a93972a0e2d928aee9afd4ac7ec97178dcf5dc90d528829'


class MonitorExitTests(unittest.TestCase):
    def test_same_emulators_with_no_disks_or_guest_execution(self):
        data = (ROOT / 'monitor/idle.json.gz').read_bytes()
        self.assertEqual(hashlib.sha256(data).hexdigest(), IDLE)
        groups = json.loads(gzip.decompress(data))
        self.assertEqual(set(groups), {'sample', 'normal'})
        for group, count in (('sample', 5), ('normal', 50)):
            hosts = groups[group]['machines']
            full = (json.dumps(hosts, sort_keys=True, indent=2) + '\n').encode()
            self.assertEqual(hashlib.sha256(full).hexdigest(), groups[group]['input_sha256'])
            self.assertEqual(set(hosts), {'aarch64', 'x86_64'})
            for arch, letter in (('aarch64', 'a'), ('x86_64', 'x')):
                machine = hosts[arch]
                same = ROOT / f'raid-timed-{letter}1.json.gz'
                tested = json.loads(gzip.decompress(same.read_bytes()))['report']
                self.assertEqual(machine['qemu'], tested['qemu_sha256'])
                self.assertEqual(machine['options'], Q['OPTIONS'] + (['-accel', 'kvm'] if letter == 'x' else []))
                self.assertEqual(set(machine['results']), {'confirm', 'close'})
                for mode, results in machine['results'].items():
                    with self.subTest(arch=arch, group=group, method=mode):
                        late = int((group, arch, mode) == ('normal', 'x86_64', 'close'))
                        outcomes = Counter(row['outcome'] for row in results)
                        self.assertEqual(len(results), count)
                        self.assertEqual(outcomes['pending'], late)
                        self.assertEqual(outcomes['clean'], count - late)
                        for row in results:
                            self.assertEqual(row['initial'], {'running': False, 'status': 'prelaunch'})
                            self.assertGreater(row['elapsed_ns'], 0)
                            if row['outcome'] == 'pending':
                                self.assertGreaterEqual(row['elapsed_ns'], Q['WAIT'] * 1e9)
                            # Even the process that needed cleanup exited zero.
                            self.assertEqual(row['exit'], 0)
