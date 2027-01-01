# SPDX-License-Identifier: MIT
"""Check the workload transcript, worker identities and measured intervals."""

from pathlib import Path
import runpy
import unittest

C = runpy.run_path(str(Path(__file__).with_name('check.py')))


def console(cpus=4, system='keruba', measured=True):
    events = [
        'CLOUD-CHECK shared=ok',
        f'K-ZLIB cpus={cpus} pid=43 input_bytes=1572864 tid0=44 cpu0=0 start0_ns=10 end0_ns=60 '
        f'zbytes0=65532 tid1=45 cpu1={cpus-1} start1_ns=20 end1_ns=47 zbytes1=65000 tls=ok verified=2',
        'K-ZLIB exit=0',
        'CLOUD-CHECK END',
    ]
    if system == 'keruba':
        if cpus > 1:
            events += ['Keruba SMP outstanding_at_stop=0',
                       *(f'Keruba SMP cpu={i} runs=10 timer=2' for i in range(cpus)),
                       f'Keruba SMP parked={cpus-1} migrations=3 overlap_ns=30']
        if measured:
            if cpus == 1:
                events += ['Keruba pairs runs=0 tracked=0 omitted=0']
            else:
                events += ['Keruba pairs runs=4 tracked=1 omitted=0',
                           'Keruba pair cpu=3 local=44 worker=45 pid=43 epoch=5 vm=15 root=2 runs=4 '
                           'start0=15 end0=55 idle0=57 start1=25 end1=59 idle1=61 overlap_ns=30']
        events += ['Keruba power down']
    else:
        events += ['reboot: Power down']
    return ('\r\n'.join(events) + '\r\n').encode()


class Compression(unittest.TestCase):
    def test_controls_and_the_single_cpu_negative_control(self):
        for count in (1, 4):
            for system in ('linux', 'keruba'):
                raw = console(count, system, False)
                result = C['inspect'](raw, count, system, False)
                self.assertNotIn('work_overlap_ns', result)
        single = C['inspect'](console(1), 1, 'keruba', True)
        self.assertEqual(single['work_overlap_ns'], 0)
        self.assertIsNone(single['sample'])

    def test_intersection_excludes_time_outside_either_zlib_call(self):
        result = C['inspect'](console(), 4, 'keruba', True)
        self.assertEqual(result['sample']['overlap_ns'], 30)
        self.assertEqual(result['work_overlap_ns'], 22)
        self.assertEqual(result['smp']['parked'], 3)
        self.assertEqual(result['pair_runs'], 4)

    def test_rejects_mismatched_or_missing_work(self):
        for original, new in (
                (b'cpu1=3', b'cpu1=1'), (b'pid=43 epoch', b'pid=10 epoch'),
                (b'input_bytes=1572864', b'input_bytes=0'), (b'tid0=44', b'tid0=43'),
                (b'worker=45', b'worker=46'), (b'end1_ns=47', b'end1_ns=25'),
                (b'start0_ns=10', b'start0_ns=60'), (b'zbytes1=65000', b'zbytes1=0'),
                (b'tls=ok', b'tls=bad'), (b'verified=2', b'verified=1'),
                (b'K-ZLIB exit=0', b'K-ZLIB exit=1'),
                (b'K-ZLIB exit=0', b'K-ZLIB exit=0\r\nK-ZLIB exit=0'),
                (b'omitted=0', b'omitted=1'), (b'cpu=0 runs=10', b'cpu=0 runs=2'),
                (b'epoch=5', b'epoch=0'), (b'K-ZLIB cpus=', b'Traceback (most recent call last)\r\nK-ZLIB cpus='),
                (b'Keruba power down', b'other\r\nKeruba power down')):
            with self.subTest(original=original, new=new), self.assertRaises(ValueError):
                C['inspect'](console().replace(original, new), 4, 'keruba', True)

    def test_requires_a_distinct_measured_boot(self):
        with self.assertRaisesRegex(ValueError, 'missing Keruba pair'):
            C['inspect'](console(measured=False), 4, 'keruba', True)
        with self.assertRaisesRegex(ValueError, 'control boot'):
            C['inspect'](console(), 4, 'keruba', False)

    def test_console_transfer_preserves_every_line(self):
        import shlex
        requests = C['drive'](4)
        lines = []
        for _, command in requests[:-1]:
            self.assertLess(len(command), 512)
            tokens = shlex.split(command.decode())
            self.assertEqual(tokens[:2], ['printf', '%s\\n'])
            self.assertEqual(tokens[-2:], ['>>' if lines else '>', C['TARGET']])
            lines.extend(tokens[2:-2])
        self.assertEqual('\n'.join(lines) + '\n', C['GUEST'].read_text())
        self.assertIn(b'/usr/bin/python3 -I -S /run/keruba-zlib.py 4', requests[-1][1])
