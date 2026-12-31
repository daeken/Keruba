# SPDX-License-Identifier: MIT
"""Check case attribution and exact payload review without QEMU."""

import json
from pathlib import Path
import runpy
import unittest

HERE = Path(__file__).resolve().parent
RUN = runpy.run_path(str(HERE / 'run.py'))
CASES = RUN['CASES']
observe = RUN['observe']


def serial(arch, system, cases, statuses=None):
    statuses = statuses or {}
    lines = ['Linux version 6.12.121 control rootfstype=ext4 ro init=/sbin/init'
             if system == 'linux' else 'Keruba root /dev/vda ext4 read_only=true']
    lines.append(f'MUSL-THREADS ready {arch} {",".join(cases)}')
    for case in cases:
        name, *steps = CASES[case]
        prefix = f'MUSL-THREAD {case} '
        lines.extend((f'MUSL-THREADS start {case}', prefix + 'BEGIN ' + name))
        status = statuses.get(case, 0)
        if not status:
            lines.extend(prefix + f'STEP {n:02d} ' + text for n, text in enumerate(steps, 1))
            lines.append(prefix + 'PASS ' + name)
        lines.append(f'MUSL-THREADS end {case} {status}')
    lines.extend(('MUSL-THREADS done', '[ 2.1] reboot: Power down'
                  if system == 'linux' else 'Keruba power down', ''))
    return '\r\n'.join(lines).encode()


class MuslThreadOracle(unittest.TestCase):
    def test_reports_full_and_selected_results_in_execution_order(self):
        for arch, system, cases in (('aarch64', 'linux', tuple(CASES)), ('x86_64', 'keruba', ('06', '03'))):
            with self.subTest(arch=arch):
                raw = serial(arch, system, cases)
                self.assertEqual(observe(raw, arch, system, cases), [(case, 0, True) for case in cases])

    def test_launch_uses_read_only_disk_and_restricted_server_devices(self):
        for arch, accel in (('aarch64', None), ('x86_64', 'tcg')):
            with self.subTest(arch=arch):
                argv = RUN['command_for'](arch, '/test/qemu', '/test/kernel', Path('/test/root.img'),
                                          4, ('03', '04'), accel)
                self.assertIn('user,id=net0,restrict=on,ipv6=off', argv)
                self.assertIn('rng-random,filename=/dev/urandom,id=rng0', argv)
                self.assertFalse(any('hostfwd=' in arg for arg in argv))
                root = json.loads(argv[argv.index('-blockdev') + 1])
                self.assertIs(root['read-only'], True)
                self.assertIs(root['file']['read-only'], True)
                append = argv[argv.index('-append') + 1]
                self.assertIn('rootfstype=ext4 ro init=/sbin/init', append)
                self.assertTrue(append.endswith('keruba.musl_threads=03,04'))

    def test_case_failure_retains_following_results(self):
        cases = ('01', '04', '06')
        raw = serial('aarch64', 'keruba', cases, {'04': 142})
        self.assertEqual(observe(raw, 'aarch64', 'keruba', cases),
                         [('01', 0, True), ('04', 142, False), ('06', 0, True)])

    def test_success_requires_exact_steps(self):
        cases = ('02', '06')
        raw = serial('x86_64', 'linux', cases)
        for broken in (
            raw.replace(b'02 STEP 01', b'02 STEP 02'),
            raw.replace(b'02 PASS condition-handoff', b'02 PASS condition-broadcast'),
            raw.replace(b'released its mutex', b'released a lock'),
            raw.replace(b'02 STEP 01', b'02 STEP 01\rjunk'),
        ):
            with self.subTest(broken=broken):
                self.assertEqual(observe(broken, 'x86_64', 'linux', cases),
                                 [('02', 0, False), ('06', 0, True)])

    def test_rejects_incomplete_or_misattributed_capture(self):
        cases = ('02', '06')
        raw = serial('x86_64', 'linux', cases)
        for broken in (
            raw.replace(b'reboot: Power down', b'reboot: Restarting'),
            raw.replace(b'MUSL-THREADS done', b'MUSL-THREADS quit'),
            raw.replace(b'rootfstype=ext4 ro', b'rootfstype=ext4 rw'),
            raw.replace(b'MUSL-THREADS start 06', b'MUSL-THREADS start 02'),
            raw.replace(b'MUSL-THREADS end 06 0', b'MUSL-THREADS end 06 999'),
            raw + b'MUSL-THREAD 02 PASS condition-handoff\n',
        ):
            with self.subTest(broken=broken), self.assertRaises(ValueError):
                observe(broken, 'x86_64', 'linux', cases)
        with self.assertRaises(ValueError):
            observe(raw, 'x86_64', 'linux', ('02', '02'))


if __name__ == '__main__':
    unittest.main()
