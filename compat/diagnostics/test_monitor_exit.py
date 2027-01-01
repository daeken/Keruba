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
STOPPED = 'c1711c3f025db5373187a9c70946057aa72d1a6a2494f1e6b9f7d2e9e66d2fd9'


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

    def test_stopped_guest_is_excluded_and_repeated_on_the_same_inputs(self):
        raw = (ROOT / 'monitor/stopped.json.gz').read_bytes()
        self.assertEqual(hashlib.sha256(raw).hexdigest(), STOPPED)
        data = json.loads(gzip.decompress(raw))
        self.assertEqual(data['reason'], 'QEMU timed out after 1800s')
        self.assertEqual(data['runner'], '3b2f25071c314426f26f846bf5c0e22077bfd192')
        self.assertEqual(set(data['logs']), {'keruba', 'linux'})
        self.assertIsNone(data['logs']['keruba']['status'])
        self.assertEqual(data['logs']['linux']['status'], 0)

        # The live process still matched the original arguments and working
        # directory after QEMU reported the guest was no longer running.
        sample = data['observation']
        self.assertTrue(sample['matches_launch'] and sample['matches_directory'])
        self.assertFalse(sample['status_present'] or sample['console_present'])
        self.assertEqual(sample['stopped_status'], {'running': False, 'status': 'shutdown'})
        records, case = sample['records'], data['logs']['keruba']
        self.assertEqual(records['launch.json']['sha256'], case['launch_sha256'])
        self.assertEqual(records['stdin.bin']['sha256'], case['input_sha256'])
        before = (json.dumps(case['latency'], sort_keys=True, indent=2) + '\n').encode()
        self.assertEqual(hashlib.sha256(before).hexdigest(), records['latency.json']['sha256'])
        self.assertGreater(sample['observed_ns'] - records['latency.json']['mtime_ns'], 387 * 10**9)
        self.assertGreater(case['serial_mtime_ns'], sample['observed_ns'])
        self.assertGreaterEqual(case['serial_mtime_ns'] - records['launch.json']['mtime_ns'], 1800 * 10**9)

        steady = runpy.run_path(str(HERE.parent / 'threads/steady_record.py'))
        name = 'raid-timed-a4'
        packed = (ROOT / (name + '.json.gz')).read_bytes()
        self.assertEqual(hashlib.sha256(packed).hexdigest(), steady['RUNS'][name])
        retry = json.loads(gzip.decompress(packed))
        self.assertEqual(set(retry['logs']), set(steady['LABELS']))
        for log in retry['logs'].values():
            self.assertIs(log['latency']['quit_acknowledged'], True)
            self.assertEqual(log['status'], 0)
        for system, log in data['logs'].items():
            with self.subTest(system=system):
                peer = retry['logs'][system]
                self.assertEqual(log['launch'], peer['launch'])
                self.assertEqual(log['input_sha256'], peer['input_sha256'])
                self.assertEqual(log['kernel'], retry['report']['kernels'][system])
                self.assertEqual(log['qemu'], retry['report']['qemu_sha256'])
                self.assertNotIn('quit_acknowledged', log['latency'])
                counts = Q['BLOCK']['review'](log['latency'], log['launch_sha256'])
                if system == 'keruba':
                    self.assertEqual([counts[k]['operations'] for k in ('read', 'write', 'flush')],
                                     [23922, 34599, 5409])
                    self.assertEqual(hashlib.sha256(log['serial'].encode()).hexdigest(), log['serial_sha256'])
                self.assertEqual(log['stderr_sha256'], hashlib.sha256(b'').hexdigest())
                serial = log['serial'].encode()
                check = steady['CHECK']
                check['check_serial'](serial, system, 4, True, platform=check['ARM'])
                work = steady['C']['observations'](check['serial_lines'](serial))
                self.assertEqual((work['committed'], work['fds']), (256, 3))
                report = log['e2fsck'].splitlines()
                self.assertEqual(len(report), 7)
                for n in range(1, 6):
                    self.assertTrue(report[n].startswith(f'Pass {n}: '))
                self.assertTrue(report[6].startswith('cloudimg-rootfs: '))
                self.assertTrue(report[6].endswith(' blocks'))
