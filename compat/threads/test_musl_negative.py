# SPDX-License-Identifier: MIT
"""Replay the first rejected AArch64 four-CPU musl control offline."""

from pathlib import Path
import unittest

from compat.threads import gate


FIXTURE = Path(__file__).resolve().parents[1] / 'results/thread-musl-rejected-20270101'
MUSL = gate.MUSL
RECORD = gate.REC
CASES = MUSL['CASES']
REJECTION = 'unexpected pthread case output or status'
NOTICE = b'[    8.046920] hrtimer: interrupt took 32068992 ns\r\n'


class MuslNegativeControlTests(unittest.TestCase):
    def setUp(self):
        self.manifest = gate.read(FIXTURE / 'manifest.json')
        self.boots = self.manifest['boots']

    def test_strict_replay_of_the_three_captures(self):
        self.assertEqual(self.manifest['schema'], 'keruba-thread-musl-rejection/1')
        self.assertEqual(self.manifest['keruba_revision'], '48db0b510492c1ba071c47fc8567d68b8fe54dd5')
        all_cases = [(case, 0, True) for case in CASES]
        inputs = MUSL['INPUTS']['aarch64']
        kernel = {'linux': inputs['linux'],
                  'keruba': '1130976397c4b87dc62e99564401c3908a7f26fc6ab01fd8cbcb3d53af892207'}
        for key in ('linux-1', 'keruba-1', 'linux-4'):
            with self.subTest(boot=key):
                system, cpus = key.split('-')
                capture = self.boots[key]
                profile = MUSL['Boot']('arm-tcg', int(cpus), 'linux' if system == 'linux' else 'after', '')
                launch = MUSL['launch_for'](profile)
                launch['sha256'] = {'disk': inputs['disk'], 'kernel': kernel[system],
                                    'qemu': MUSL['PROFILES']['arm-tcg'].qemu}
                self.assertEqual(capture['launch'], launch)
                self.assertEqual(MUSL['RUN']['check_launch'](capture['launch']), launch)

                raw = (FIXTURE / f'{key}.serial.bin').read_bytes()
                original = capture['serial_original_sha256']
                self.assertRegex(original, r'^[0-9a-f]{64}$')
                self.assertEqual(RECORD['sha'](raw), capture['serial_retained_sha256'])
                self.assertEqual(original == capture['serial_retained_sha256'], system == 'keruba')
                banner = [match[2] for match in RECORD['BANNER'].finditer(raw)]
                self.assertEqual(banner, [RECORD['REDACTION']] if system == 'linux' else [])
                self.assertEqual((capture['qemu_status'], capture['stderr_bytes']), (0, 0))
                self.assertEqual(capture['stderr_sha256'], RECORD['sha'](b''))
                self.assertEqual(MUSL['RUN']['observe'](raw, 'aarch64', system, CASES), all_cases)

                def strict(serial):
                    return MUSL['check_serial'](serial, b'', capture['qemu_status'], profile,
                                                init_may_run=True)

                if key == 'linux-4':
                    self.assertEqual((capture['result'], capture['detail'], capture['case']),
                                     ('rejected', REJECTION, '06'))
                    self.assertEqual(capture['extra_line'].encode(), NOTICE)
                    self.assertEqual(raw.count(NOTICE), 1)
                    lines = raw.splitlines(keepends=True)
                    index = capture['extra_line_number'] - 1
                    _, step_one, step_two, _ = MUSL['RUN']['probe_markers']('06')
                    self.assertEqual(lines[index - 1:index + 2], [step_one + b'\r\n', NOTICE, step_two + b'\r\n'])
                    with self.assertRaises(ValueError) as rejected:
                        strict(raw)
                    self.assertEqual(str(rejected.exception), REJECTION)
                    # This in-memory comparison isolates the reason for rejection.
                    self.assertEqual(strict(raw.replace(NOTICE, b'', 1)), (all_cases, None))
                else:
                    self.assertEqual(capture['result'], 'accepted')
                    observed, counters = strict(raw)
                    self.assertEqual(observed, all_cases)
                    parked = counters['parked'] if counters is not None else None
                    self.assertEqual(parked, 0 if system == 'keruba' else None)
                    self.assertEqual(capture['parked_workers'], parked)

    def test_gate_stopped_before_the_four_cpu_keruba_boot_and_pair(self):
        self.assertEqual(set(self.boots), {'linux-1', 'keruba-1', 'linux-4', 'keruba-4'})
        self.assertEqual(self.boots['keruba-4'], {'result': 'skipped', 'blocked_by': 'linux-4'})
        self.assertEqual(self.manifest['pairs'], {
            '1': {'boots': ['linux-1', 'keruba-1'], 'result': 'accepted'},
            '4': {'boots': ['linux-4', 'keruba-4'], 'result': 'skipped', 'blocked_by': 'linux-4'},
        })
        self.assertFalse((FIXTURE / 'keruba-4.serial.bin').exists())
        log = (FIXTURE / 'gate-musl.log').read_bytes()
        self.assertEqual(RECORD['sha'](log), self.manifest['gate_log']['retained_sha256'])
        expected = []
        for key in ('linux-1', 'keruba-1', 'linux-4'):
            expected.append(f'Checking aarch64 musl {key}')
            expected.extend(f'{case} PASS exit=0 {MUSL["RUN"]["CASES"][case][0]}' for case in CASES)
            expected.append(f'Raw serial and QEMU stderr in $RUN_ROOT/musl/{key}')
        expected.append(f'Thread gate: {REJECTION}')
        self.assertEqual(log, ('\n'.join(expected) + '\n').encode())


if __name__ == '__main__':
    unittest.main()
