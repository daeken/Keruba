# SPDX-License-Identifier: MIT
"""Check the new controls independently of the frozen interrupt suite."""

from pathlib import Path
import runpy
import unittest

from compat.threads import record


class PlainDeadlineTests(unittest.TestCase):
    def test_control_only_changes_the_case_table(self):
        root = Path(__file__).resolve().parents[1] / 'thread-interrupt'
        generator = runpy.run_path(str(root / 'plain.py'))
        source = (root / 'pthread.c').read_text()
        control = generator['control'](source)
        before, ordinary = control.split('static const struct test cases[] = {\n')
        table, after = ordinary.split('\n};\n', 1)
        self.assertTrue(source.startswith(before))
        self.assertTrue(source.endswith(after))
        self.assertEqual(table.splitlines(), [
            '    { "relative-plain", FUTEX_WAIT_PRIVATE, 0, 1, EINTR },',
            '    { "monotonic-plain", FUTEX_WAIT_BITSET_PRIVATE, 0, 1, EINTR },',
            '    { "realtime-plain", FUTEX_WAIT_BITSET_PRIVATE | FUTEX_CLOCK_REALTIME, 0, 1, EINTR },',
        ])
        with self.assertRaisesRegex(ValueError, 'unique timed case'):
            generator['control'](source.replace('SA_RESTART, 1, EINTR', '0, 1, EINTR'))

    def test_original_and_plain_controls_replay_separately(self):
        for suite in (record.INTERRUPT, record.PLAIN):
            with self.subTest(name=suite.name):
                self.assertEqual(record.review(suite.result, suite=suite), 8)
        self.assertEqual(record.PLAIN.revision, 'b216ca653d723b669ceb95b967569652843e1aa5')
        self.assertNotIn(record.PLAIN.name, record.SUITES)
        for key, arch, cpus, system in record.profiles():
            suite = record.PLAIN
            serial = (suite.result / suite.name / f'{key}.serial.bin').read_bytes()
            lines = [line for line in serial.splitlines() if line.startswith(b'KERUBA-PTHREAD ')]
            self.assertEqual(sum(b'STEP 01 one waiter moved off its original word' in line for line in lines), 3)
            self.assertEqual(sum(b'STEP 02 the handler ran and the wait returned EINTR' in line for line in lines), 3)
            changed = serial.replace(b'returned EINTR', b'returned EAGAIN', 1)
            with self.assertRaisesRegex(ValueError, 'payload changed'):
                record.check_boot(changed, b'', 0, arch, cpus, system, suite=suite, init_may_run=True)
