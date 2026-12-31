# SPDX-License-Identifier: MIT
"""The WAL check requires a successful producer and independent recovery."""
from pathlib import Path
import unittest
from unittest.mock import Mock, patch

from compat.threads import wal_exit


def console(recovery):
    markers = (['recovered=4 pending=0 integrity=ok', 'persisted=5 checkpoint=truncate integrity=ok',
                'recover=0'] if recovery else
               ['worker=nonleader threads=3 committed=4 pending=32 spill=ok',
                'child=23 main-rows=0 wal=present shm=present', 'produce=0'])
    return ['CLOUD-CHECK shared=ok', *('KERUBA-WAL ' + m for m in markers),
            'KERUBA-WAL system=running', 'CLOUD-CHECK END']


class WalExitTests(unittest.TestCase):
    def test_incomplete_or_wrong_phase_is_not_a_success(self):
        for recovery in (True, False):
            output = console(recovery)
            with self.subTest(recovery=recovery):
                self.assertEqual(len(wal_exit.observations(output, recovery)), 4)
                for lines in [console(not recovery), output[:2] + output[3:],
                              output[:2] + output[1:], output + [output[1]],
                              output + ['Traceback (most recent call last):'],
                              output + ['Failed to start unit.service']]:
                    with self.assertRaises(ValueError):
                        wal_exit.observations(lines, recovery)

    def test_wrong_exit_spill_or_commit_fails_despite_clean_system(self):
        for recovery, line, field in [(False, 1, 'spill=ok'), (False, 2, 'child=23'),
                                      (False, 2, 'main-rows=0'), (True, 1, 'pending=0'),
                                      (True, 2, 'persisted=5'), (True, 2, 'checkpoint=truncate')]:
            output = console(recovery)
            self.assertIn(field, output[line])
            output[line] = output[line].replace(field, 'wrong')
            with self.subTest(field=field), self.assertRaises(ValueError):
                wal_exit.observations(output, recovery)

    def test_terminal_wrap_requires_the_exact_transferred_bytes(self):
        echo = next(b'ubuntu# ' + data.removesuffix(b'\n') for _, data in wal_exit.drive(False)
                    if b'WAL setup failed' in data)
        margin = 320
        self.assertEqual(echo[margin - 4:margin + 2], b'keruba')
        wire = b'\x1b[?2004l\r\x1b[?2004h' + echo[:margin] + b' \r' + echo[margin:] + b'\r\n'
        visible = wal_exit.WORK['CHECK']['serial_lines'](wire)
        self.assertEqual(len(visible), 1)
        self.assertIn('/run/keru ba-wal.py', visible[0])

        def warnings(raw, seen=visible):
            return wal_exit.SERVICE['console_warnings']({'warnings': seen}, raw=raw, guest=wal_exit.GUEST,
                                                       target=wal_exit.TARGET)

        self.assertEqual(warnings(wire), [])
        self.assertEqual(warnings(wire, visible * 2), visible)
        self.assertEqual(warnings(wire, [*visible, 'system warning']), ['system warning'])
        for wrong in [wire.replace(b' \rb', b' b'), wire.replace(b'u \rb', b' \rub'),
                      wire.replace(b' \rb', b' \r\nb'), wire.replace(b'WAL setup', b'Other job')]:
            with self.subTest(raw=wrong):
                alerts = wal_exit.WORK['CHECK']['serial_lines'](wrong)
                self.assertEqual(warnings(wrong, alerts), alerts)

    def test_each_recovery_boot_gets_the_other_kernels_exact_disk(self):
        vm = Mock(out=Path('test-run'), cpus=4)
        calls = []

        def boot(label, system, requests, **options):
            handoff = len(calls) >= 2
            self.assertEqual(requests, wal_exit.drive(handoff))
            mode = b'recover' if handoff else b'produce'
            self.assertTrue(any(b'/run/keruba-wal.py ' + mode + b' /var/tmp/keruba-wal.db' in data
                                for _, data in requests))
            calls.append((label, system, options))
            return {'after': f'disk-{label}', 'system': system}, console(handoff)

        vm.boot.side_effect = boot
        with patch.dict(wal_exit.SERVICE, warnings=Mock(return_value={})):
            wal_exit.run(vm)
        self.assertEqual(calls, [
            ('linux', 'linux', {}), ('keruba', 'keruba', {}),
            ('linux-to-keruba', 'keruba', {'before': 'disk-linux', 'source': vm.out / 'linux/root.img'}),
            ('keruba-to-linux', 'linux', {'before': 'disk-keruba', 'source': vm.out / 'keruba/root.img'}),
        ])
        vm.finish.assert_called_once_with('wal-exit', wal_exit.GUEST)


if __name__ == '__main__':
    unittest.main()
