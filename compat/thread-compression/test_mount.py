# SPDX-License-Identifier: MIT
"""A real timeout during the one-CPU Ubuntu compression comparison."""

from hashlib import sha256
import json
from pathlib import Path
import runpy
import unittest

HERE = Path(__file__).resolve().parent
C = runpy.run_path(str(HERE / 'check.py'))
ROOT = HERE.parent / 'results/thread-mount-rejected-20270101'
CASE = ROOT / 'flush-x86_64-203fcd0'


def load(path):
    return json.loads(path.read_bytes())


def digest(file):
    return sha256(file.read_bytes()).hexdigest()


class FlushAtMount(unittest.TestCase):
    def test_repeat_used_the_same_inputs(self):
        failure = load(CASE / 'report.json')
        index = load(ROOT.parent / 'thread-compression-20270101/index.json')
        repeat = index['comparisons']['weighted-x86_64-1.json.gz']
        for key, saved in [('measured', 'kernel_sha256'), ('disk', 'disk_before_sha256'),
                           ('qemu', 'qemu_sha256'), ('revision', 'revision')]:
            self.assertEqual(repeat[key], failure[saved])
        self.assertEqual((repeat['outcome'], repeat['boots'], repeat['pair_runs']), ('pass', 3, 0))

    def test_timeout_before_the_first_command(self):
        result = load(CASE / 'report.json')
        self.assertEqual((result['arch'], result['cpus'], result['suite'], result['step']),
                         ('x86_64', 1, 'thread-compression', 'measured'))
        with self.subTest('same input as the successful four-CPU pilot'):
            index = load(ROOT.parent / 'thread-compression-20270101/index.json')
            pilot = index['comparisons']['pilot-x86_64-4.json.gz']
            for key, saved in [('measured', 'kernel_sha256'), ('disk', 'disk_before_sha256'),
                               ('qemu', 'qemu_sha256'), ('revision', 'revision')]:
                self.assertEqual(pilot[key], result[saved])
        work = C['WORK']
        cmd = work['AMD']['BOOT']['command']('cloud', '$QEMU', Path('$KERNEL'), Path('$ROOT'), 1)
        timer = work['timer_request'](cmd)
        block = cmd.index('-blockdev') + 1
        device = json.loads(cmd[block])
        self.assertEqual(device['file']['filename'], str(Path('$ROOT').resolve()))
        device['file']['filename'] = '$ROOT'
        cmd[block] = json.dumps(device)
        self.assertEqual(cmd, result['argv'])
        standard = work['CHECK']['drive'](True, platform=work['AMD']['NATIVE'])
        steps = standard[:-2] + timer + C['drive'](1) + standard[-2:]
        planned = b''.join(data for _, data in steps)
        self.assertEqual(sha256(planned).hexdigest(), result['planned_input_sha256'])
        self.assertIsNone(result['qemu_status'])
        self.assertEqual(result['qemu_stderr_bytes'], 0)

        serial = CASE / 'serial.bin'
        self.assertEqual(digest(serial), result['serial_sha256'])
        lines = serial.read_text().splitlines()
        self.assertNotIn('/sbin/init entry=', serial.read_text())
        self.assertNotIn('Keruba power down', lines)
        self.assertEqual(lines[-3], 'Keruba boot refused ext4 errno 110')
        event = result['timeout']
        self.assertEqual(event, dict(op='flush', sector=0, bytes=0,
                                     elapsed_ns=30000009004, allowance_ns=30000000000))
        self.assertEqual(lines[-2], 'Keruba block timeout op={op} sector={sector} bytes={bytes} '
                         'elapsed_ns={elapsed_ns} allowance_ns={allowance_ns}'.format(**event))
        self.assertEqual(lines[-1], 'Keruba disk shutdown errno 110')

    def test_journal_replay_on_a_copy(self):
        record = load(CASE / 'report.json')
        old, = (r for r in load(ROOT / 'mounts.json')['runs'] if r['name'] == 'x86_64-5bdd9ab')
        for field in ('disk_before_sha256', 'disk_after_sha256', 'e2fsck_sha256'):
            self.assertEqual(record[field], old[field])
        self.assertEqual(record['e2fsck_status'], 0)
        self.assertEqual(digest(CASE / 'check.txt'), record['e2fsck_sha256'])
        self.assertIn('skipping journal recovery', (CASE / 'check.txt').read_text())
        directory = CASE / 'replay'
        replay = load(directory / 'result.json')
        self.assertEqual(replay['before'], record['disk_after_sha256'])
        self.assertNotEqual(replay['before'], replay['after'])
        for name, options in [('apply', ['-p', '-E', 'journal_only']), ('verify', ['-fn'])]:
            self.assertEqual(replay[name]['status'], 0)
            self.assertEqual(replay[name]['args'], options)
            self.assertEqual(replay[name]['sha256'], digest(directory / (name + '.txt')))
        self.assertIn('recovering journal', (directory / 'apply.txt').read_text())
        verify = (directory / 'verify.txt').read_text()
        self.assertNotIn('Warning:', verify)
        for n in range(1, 6):
            self.assertIn(f'Pass {n}:', verify)
        self.assertIn('needs_recovery', replay['initial']['Filesystem features'].split())
        self.assertNotIn('needs_recovery', replay['replayed']['Filesystem features'].split())
        self.assertEqual(replay['replayed']['Filesystem state'], 'clean')
        for field in ('Free blocks', 'Free inodes'):
            self.assertEqual(replay['initial'][field], replay['replayed'][field])
