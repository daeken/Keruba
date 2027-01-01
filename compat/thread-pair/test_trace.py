# SPDX-License-Identifier: MIT
"""Check paired-execution records with synthetic serial captures."""

from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent
TRACE = runpy.run_path(str(HERE / 'trace.py'))
CHECK = runpy.run_path(str(HERE / 'check.py'))
RECORD = runpy.run_path(str(HERE / 'test_check.py'))['record']
PINNED = {'01': (4, 5, 0, 1)}
UNPINNED = {'02': (7, 8, -1, -1)}
MAPPINGS = {'03': (10, 11, 0, 1)}


def sample(**overrides):
    fields = dict(cpu=1, local=4, worker=5, pid=3, epoch=42, vm=10, root=14, runs=16,
                  start0=15, end0=25, idle0=30, start1=12, end1=24, idle1=31, overlap_ns=9)
    fields.update(overrides)
    return b'Keruba pair ' + ' '.join(f'{k}={v}' for k, v in fields.items()).encode('ascii')


def console(runs, samples=(), omitted=0, tracked=None):
    if tracked is None:
        tracked = len(samples)
    header = f'Keruba pairs runs={runs} tracked={tracked} omitted={omitted}'.encode('ascii')
    return b'\r\n'.join((b'K-THREADS done', b'Keruba SMP outstanding_at_stop=0',
                        header, *samples, b'Keruba power down', b''))


class TraceChecks(unittest.TestCase):
    def test_one_sample_cannot_establish_two_cases(self):
        placements = {**PINNED, '02': (5, 4, -1, -1)}
        with self.assertRaisesRegex(ValueError, 'worker TID reused'):
            TRACE['observe'](console(16, (sample(),)), placements, 2)

    def test_one_cpu_requires_an_empty_summary(self):
        result = TRACE['observe'](console(0), {'01': (4, 5, 0, 0)}, 1)
        self.assertEqual(result, {'runs': 0, 'tracked': 0, 'omitted': 0, 'pairs': [], 'cases': {'01': None}})
        for raw in (console(16, (sample(),)), console(0, omitted=1), b'K-THREADS done\nKeruba power down\n'):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                TRACE['observe'](raw, {}, 1)

    def test_exact_arithmetic_pairs_and_optional_mapping_pair(self):
        second = sample(cpu=2, local=8, worker=7, pid=6, epoch=43, vm=11, root=15, runs=9)
        other = sample(cpu=3, local=40, worker=41, epoch=45, runs=1, start1=1, end1=11, idle1=13, overlap_ns=0)
        placements = {**PINNED, **UNPINNED, **MAPPINGS}
        raw = console(26, (sample(), second, other))
        result = TRACE['observe'](raw, placements, 4)
        self.assertTrue(result['cases']['01']['pinned_placement'])
        self.assertEqual(result['cases']['02']['overlap_ns'], 9)
        self.assertIsNone(result['cases']['03'])

        mapping = sample(local=10, worker=11, pid=9, epoch=44, runs=2,
                         start0=15, end0=15, idle0=15, overlap_ns=0)
        result = TRACE['observe'](console(28, (sample(), second, mapping, other)), placements, 4)
        self.assertEqual(result['cases']['03']['runs'], 2)
        self.assertEqual(result['cases']['03']['overlap_ns'], 0)

    def test_reports_when_the_recorded_pinned_pair_used_different_cpus(self):
        for changed in (sample(local=5, worker=4), sample(cpu=2)):
            with self.subTest(changed=changed):
                result = TRACE['observe'](console(16, (changed,)), PINNED, 3)
                self.assertFalse(result['cases']['01']['pinned_placement'])
                self.assertEqual(result['cases']['01']['overlap_ns'], 9)

    def test_requires_positive_overlap_for_each_selected_arithmetic_case(self):
        reversed_cpu_order = sample(start0=1, end0=11, idle0=13, overlap_ns=0)
        for raw in (
            console(0),
            console(16, (sample(local=4, worker=99),)),
            console(16, (reversed_cpu_order,)),
        ):
            with self.subTest(raw=raw), self.assertRaisesRegex(ValueError, 'case 01.*positive'):
                TRACE['observe'](raw, PINNED, 2)
        with self.assertRaisesRegex(ValueError, 'case 02.*positive'):
            TRACE['observe'](console(16, (sample(),)), {**PINNED, **UNPINNED}, 2)

    def test_rejects_invalid_trace_shape_and_counts(self):
        raw = console(16, (sample(),))
        invalid = (
            (raw.replace(b'Keruba power down\r\n', b''), 'completed guest shutdown'),
            (raw.replace(b'K-THREADS done\r\n', b'') + b'K-THREADS done\r\n', 'completed guest shutdown'),
            (raw.replace(sample() + b'\r\n', b'') + sample() + b'\r\n', 'outside guest shutdown'),
            (raw.replace(sample(), b'interleaved line\r\n' + sample()), 'trace is interrupted'),
            (raw.replace(b'Keruba pair cpu=', b' Keruba pair cpu='), 'malformed Keruba pair sample'),
            (raw.replace(b'vm=10 root=14', b'root=14 vm=10'), 'malformed Keruba pair sample'),
            (raw.replace(b'pid=3', b'pid=-3'), 'malformed Keruba pair sample'),
            (console(16, (sample(),), omitted=1), 'were omitted'),
            (console(16, (sample(),), tracked=2), 'tracked count'),
            (console(16, (sample(),) * 33), 'tracked count'),
            (console(15, (sample(),)), 'run count disagrees'),
            (console(0, (sample(runs=0),)), 'has no runs'),
        )
        for changed, error in invalid:
            with self.subTest(error=error), self.assertRaisesRegex(ValueError, error):
                TRACE['observe'](changed, PINNED, 4)

    def test_rejects_wrong_identities_cpus_and_intervals(self):
        invalid = (
            (console(16, (sample(cpu=0),)), 'offline worker CPU'),
            (console(16, (sample(cpu=4),)), 'offline worker CPU'),
            (console(16, (sample(local=5),)), 'task identity'),
            (console(16, (sample(epoch=0),)), 'pair ticket'),
            (console(32, (sample(), sample(local=5, worker=4, epoch=43))), 'duplicate unordered'),
            (console(32, (sample(), sample(local=6, worker=7))), 'duplicate Keruba pair ticket'),
            (console(16, (sample(start0=26),)), 'timestamps are out of order'),
            (console(16, (sample(idle1=23),)), 'timestamps are out of order'),
            (console(16, (sample(overlap_ns=10),)), 'overlap disagrees'),
            (console(16, (sample(start1=25, end1=29, overlap_ns=1),)), 'overlap disagrees'),
        )
        for changed, error in invalid:
            with self.subTest(error=error), self.assertRaisesRegex(ValueError, error):
                TRACE['observe'](changed, PINNED, 4)

    def test_capture_cli_requires_trace_only_when_requested(self):
        with TemporaryDirectory() as path, redirect_stdout(StringIO()) as output, redirect_stderr(StringIO()) as errors:
            keruba = Path(path) / 'keruba'
            RECORD(keruba, 'keruba', 'aarch64', 2, ('01',))
            self.assertEqual(CHECK['main']([str(keruba)]), 0)
            with self.assertRaises(SystemExit) as raised:
                CHECK['main']([str(keruba), '--require-pairs'])
            self.assertEqual(raised.exception.code, 1)
            self.assertIn('missing Keruba pair summary', errors.getvalue())

            serial = keruba / 'serial.bin'
            row = sample(local=23, worker=22)
            shutdown = b'\r\n'.join((b'Keruba pairs runs=16 tracked=1 omitted=0', row, b'Keruba power down'))
            serial.write_bytes(serial.read_bytes().replace(b'Keruba power down', shutdown))
            self.assertEqual(CHECK['main']([str(keruba), '--require-pairs']), 0)
            self.assertIn('overlap_ns=9 pinned_placement=true', output.getvalue())

            linux = Path(path) / 'linux'
            RECORD(linux, 'linux', 'aarch64', 2, ('01',))
            self.assertEqual(CHECK['main']([str(linux), str(keruba), '--require-pairs']), 0)
            with self.assertRaises(SystemExit) as raised:
                CHECK['main']([str(linux), '--require-pairs'])
            self.assertEqual(raised.exception.code, 1)
            self.assertIn('--require-pairs needs a Keruba capture', errors.getvalue())


if __name__ == '__main__':
    unittest.main()
