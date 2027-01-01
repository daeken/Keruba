# SPDX-License-Identifier: MIT
"""Test the pthread pair checker with synthetic Ubuntu Base captures."""

import json
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
CASES = tuple(CHECK['CASES'])
TIDS = {'linux': (40, 41), 'keruba': (23, 22)}


def console(system, arch, cpus, cases):
    lines = [f'K-THREADS ready {arch} {",".join(cases)}']
    for case in cases:
        name, *steps = CHECK['CASES'][case]
        tid0, tid1 = TIDS[system]
        pin0, pin1 = (-1, -1) if case == '02' else (0, min(1, cpus - 1))
        prefix = f'KERUBA-PTHREAD {case} '
        lines.extend((
            f'K-THREADS start {case}',
            f'{prefix}BEGIN {name}',
            f'K-PAIR {case} tid0={tid0} tid1={tid1} pin0={pin0} pin1={pin1}',
        ))
        lines.extend(f'{prefix}STEP {number:02d} {step}' for number, step in enumerate(steps, 1))
        lines.extend((f'{prefix}PASS {name}', f'K-THREADS end {case} 0'))
    poweroff = 'Keruba power down' if system == 'keruba' else '[  2.000000] reboot: Power down'
    return '\r\n'.join((*lines, 'K-THREADS done', poweroff, '')).encode('ascii')


def record(folder, system, arch, cpus, cases=CASES):
    folder.mkdir()
    argv = CHECK['BASE']['command'](arch, folder / 'qemu', folder / 'kernel',
                                    folder / 'root.img', cpus, cases)
    launch = {
        'system': system, 'arch': arch, 'cpus': cpus, 'cases': cases, 'argv': list(map(str, argv)),
        'kernel_sha256': CHECK['EXIT']['LINUX_SHA'][arch] if system == 'linux' else '0' * 64,
        'disk_sha256': '1' * 64, 'qemu_sha256': '2' * 64,
    }
    (folder / 'launch.json').write_text(json.dumps(launch))
    (folder / 'status.json').write_text('0\n')
    (folder / 'stderr.bin').write_bytes(b'')
    (folder / 'serial.bin').write_bytes(console(system, arch, cpus, cases))
    return launch


class PairChecks(unittest.TestCase):
    def test_selected_case_order_and_exact_payload(self):
        cases = ('03', '01')
        raw = console('linux', 'aarch64', 1, cases)
        self.assertEqual(len(CHECK['payload'](raw, cases)), 8)
        for requested in (('01', '03'), ('01', '01'), ('04',), (), '01', ([1],)):
            with self.subTest(requested=requested), self.assertRaises(ValueError):
                CHECK['payload'](raw, requested)
        for corrupted in (
            raw.replace(b'sixteen mapping cycles', b'fifteen mapping cycles'),
            raw.replace(b'03 STEP 02', b'03 STEP 01'),
            raw.replace(b'03 PASS', b'03 FAIL'),
            raw + b'KERUBA-PTHREAD 01 PASS pair-pinned\r\n',
        ):
            with self.subTest(corrupted=corrupted), self.assertRaises(ValueError):
                CHECK['payload'](corrupted, cases)

    def test_observations_are_variable_and_checked_separately(self):
        raw = console('linux', 'x86_64', 4, CASES)
        self.assertEqual(CHECK['placements'](raw, CASES, 4), {
            '01': (40, 41, 0, 1), '02': (40, 41, -1, -1), '03': (40, 41, 0, 1),
        })
        observation = b'K-PAIR 01 tid0=40 tid1=41 pin0=0 pin1=1\r\n'
        corruptions = (
            (b'tid0=40 tid1=41', b'tid0=40 tid1=40'),
            (b'pin0=-1 pin1=-1', b'pin0=-1 pin1=0'),
            (b'pin0=0 pin1=1', b'pin0=0 pin1=0'),
            (observation, b''),
            (observation, observation + observation),
            (b'K-PAIR 01', b'K-PAIR 03'),
        )
        for before, after in corruptions:
            changed = raw.replace(before, after)
            with self.subTest(changed=changed):
                self.assertEqual(CHECK['payload'](raw, CASES), CHECK['payload'](changed, CASES))
                with self.assertRaises(ValueError):
                    CHECK['placements'](changed, CASES, 4)
        with self.assertRaisesRegex(ValueError, 'misplaced'):
            CHECK['placements'](observation + raw.replace(observation, b''), CASES, 4)

    def test_accepts_both_architectures_and_all_four_cpu_counts(self):
        for arch in ('aarch64', 'x86_64'):
            for cpus in (1, 2, 3, 4):
                with self.subTest(arch=arch, cpus=cpus), TemporaryDirectory() as path:
                    linux, keruba = Path(path) / 'linux', Path(path) / 'keruba'
                    record(linux, 'linux', arch, cpus)
                    record(keruba, 'keruba', arch, cpus)
                    reference, candidate = CHECK['compare'](linux, keruba)
                    self.assertEqual(reference[1]['01'][:2], TIDS['linux'])
                    self.assertEqual(candidate[1]['01'][:2], TIDS['keruba'])

    def test_rejects_unmatched_capture_and_failed_guest(self):
        with TemporaryDirectory() as path:
            linux, keruba = Path(path) / 'linux', Path(path) / 'keruba'
            record(linux, 'linux', 'aarch64', 4)
            launch = record(keruba, 'keruba', 'aarch64', 4)
            metadata = keruba / 'launch.json'
            for field, value, error in (
                ('disk_sha256', '9' * 64, 'paired captures differ in disk_sha256'),
                ('argv', [*launch['argv'], '-S'], 'different QEMU configurations'),
                ('cpus', True, 'wrong pthread pair capture profile'),
            ):
                with self.subTest(field=field), self.assertRaisesRegex(ValueError, error):
                    metadata.write_text(json.dumps(dict(launch, **{field: value})))
                    CHECK['compare'](linux, keruba)

            metadata.write_text(json.dumps(launch))
            serial = keruba / 'serial.bin'
            raw = serial.read_bytes()
            serial.write_bytes(raw.replace(b'K-THREADS end 02 0', b'K-THREADS end 02 1'))
            with self.assertRaisesRegex(ValueError, 'case status failed'):
                CHECK['capture'](keruba)
            serial.write_bytes(raw.replace(b'Keruba power down', b''))
            with self.assertRaisesRegex(RuntimeError, 'guest did not complete shutdown'):
                CHECK['capture'](keruba)
            serial.write_bytes(raw)
            (keruba / 'stderr.bin').write_bytes(b'QEMU error')
            with self.assertRaisesRegex(ValueError, 'QEMU status or stderr'):
                CHECK['capture'](keruba)


if __name__ == '__main__':
    unittest.main()
