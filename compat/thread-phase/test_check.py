# SPDX-License-Identifier: MIT
"""Synthetic functional and kernel interval captures for the phase-filter checker."""

from pathlib import Path
import runpy
import unittest

CHECK = runpy.run_path(str(Path(__file__).resolve().with_name('check.py')))
BEGIN = b'KERUBA-PTHREAD 01 BEGIN phase-filter'
STEPS = (
    b'KERUBA-PTHREAD 01 STEP 01 both workers published stripes matching the scalar filter',
    b'KERUBA-PTHREAD 01 STEP 02 worker affinity and all three TLS values were preserved',
    b'KERUBA-PTHREAD 01 PASS phase-filter',
)
DONE = b'K-THREADS done'


def observation(cpus, start0=50, end0=160, start1=55, end1=155):
    return (f'K-PHASE tid0=40 tid1=41 cpu0=0 cpu1={cpus - 1}'
            f' start0={start0} end0={end0} start1={start1} end1={end1}').encode('ascii')


def sample(cpus, local=40, worker=41, cpu=None):
    if cpu is None:
        cpu = cpus - 1
    return (f'Keruba pair cpu={cpu} local={local} worker={worker} pid=39 epoch=6 vm=2 root=3'
            ' runs=12 start0=45 end0=70 idle0=76 start1=46 end1=68 idle1=77 overlap_ns=22').encode('ascii')


def capture(system, arch, phase, pair=None, *, pairs_present=False):
    shutdown = b'Keruba power down' if system == 'keruba' else b'[    2.00000] reboot: Power down'
    trace = ()
    if pair:
        trace = (b'Keruba pairs runs=12 tracked=1 omitted=0', pair)
    elif pairs_present:
        trace = (b'Keruba pairs runs=0 tracked=0 omitted=0',)
    lines = (f'K-THREADS ready {arch} 01'.encode('ascii'), b'K-THREADS start 01', BEGIN,
             phase, *STEPS, b'K-THREADS end 01 0', DONE, *trace, shutdown, b'')
    return b'\r\n'.join(lines)


class PhaseCheck(unittest.TestCase):
    def test_controls_accept_disjoint_work_windows(self):
        for system, arch, cpus in (('linux', 'aarch64', 1), ('linux', 'x86_64', 4), ('keruba', 'aarch64', 3)):
            with self.subTest(system=system, arch=arch, cpus=cpus):
                phase = observation(cpus, start0=10, end0=20, start1=30, end1=40)
                result = CHECK['observe'](capture(system, arch, phase), system, arch, cpus)
                self.assertEqual(result['windows']['cpu1'], cpus - 1)
                self.assertNotIn('work_overlap_ns', result)

    def test_kernel_interval_is_clipped_to_both_windows_on_two_to_four_cpus(self):
        for cpus in (2, 3, 4):
            with self.subTest(cpus=cpus):
                phase = observation(cpus, start0=50, end0=61, start1=55, end1=155)
                raw = capture('keruba', 'aarch64', phase, sample(cpus))
                result = CHECK['observe'](raw, 'keruba', 'aarch64', cpus, require_pairs=True)
                self.assertEqual(result['work_overlap_ns'], 6)
                self.assertEqual(result['sample']['overlap_ns'], 22)

    def test_requires_measured_work_overlap_and_exact_pair_orientation(self):
        for phase, pair, error in (
            (observation(4, start1=69), sample(4), 'no positive overlap'),
            (observation(4, end0=55), sample(4), 'no positive overlap'),
            (observation(4, start0=80), sample(4), 'no positive overlap'),
            (observation(4), sample(4, local=41, worker=40), 'exact TIDs'),
            (observation(4), sample(4, worker=42), 'exact TIDs'),
            (observation(4), sample(4, cpu=2), 'exact TIDs'),
        ):
            with self.subTest(phase=phase, pair=pair):
                raw = capture('keruba', 'x86_64', phase, pair)
                with self.assertRaisesRegex(ValueError, error):
                    CHECK['observe'](raw, 'keruba', 'x86_64', 4, require_pairs=True)

    def test_one_cpu_requires_empty_trace_in_paired_mode(self):
        phase = observation(1)
        raw = capture('keruba', 'x86_64', phase, pairs_present=True)
        result = CHECK['observe'](raw, 'keruba', 'x86_64', 1, require_pairs=True)
        self.assertIsNone(result['sample'])
        self.assertEqual(result['work_overlap_ns'], 0)
        for raw in (capture('keruba', 'x86_64', phase), capture('keruba', 'x86_64', phase, sample(2))):
            with self.assertRaises(ValueError):
                CHECK['observe'](raw, 'keruba', 'x86_64', 1, require_pairs=True)

    def test_rejects_malformed_markers_windows_and_exit_status(self):
        phase = observation(2)
        raw = capture('keruba', 'aarch64', phase)
        for changed, error in (
            (raw.replace(phase, phase + b'\r\n' + phase), 'phase-filter markers'),
            (raw.replace(b'K-PHASE ', b' K-PHASE '), 'malformed K-PHASE'),
            (raw.replace(b'tid0=40 tid1=41', b'tid0=40 tid1=40'), 'invalid phase worker TIDs'),
            (raw.replace(b'cpu0=0 cpu1=1', b'cpu0=0 cpu1=2'), 'wrong phase worker CPUs'),
            (raw.replace(b'end1=155', b'end1=18446744073709551616'), 'out-of-range phase'),
            (raw.replace(b'end1=155', b'end1=54'), 'timestamps are out of order'),
            (raw.replace(b'K-THREADS end 01 0', b'K-THREADS end 01 1'), 'phase-filter case failed'),
        ):
            with self.subTest(error=error), self.assertRaisesRegex(ValueError, error):
                CHECK['observe'](changed, 'keruba', 'aarch64', 2)
        with self.assertRaisesRegex(ValueError, 'needs a Keruba capture'):
            CHECK['observe'](capture('linux', 'aarch64', phase), 'linux', 'aarch64', 2, require_pairs=True)


if __name__ == '__main__':
    unittest.main()
