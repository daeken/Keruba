# SPDX-License-Identifier: MIT
"""Reject incomplete starts, altered handoffs, resource drift and new warnings."""
import json
from pathlib import Path
import runpy
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'service_check.py'))
observe = CHECK['observations']
PREFIX = 'KERUBA-SERVICE '


def console(handoff=False):
    observations = ['fresh-boot'] if handoff else ['reload=0'] + [
        f'start={n} exit=0' for n in range(1, 4)]
    for n in range(1, 4):
        observations += [f'BEGIN start={n}']
        observations += [f'STEP start={n} iteration={j}' for j in range(1, 9)]
        observations += [
            f'RESOURCES start={n} rounds=8 warmup=2 fds=3 limit=32 recovered=8 '
            'memory=vmrss rss_start_kib=100 rss_end_kib=104 rss_max_kib=106 '
            'rss_samples_kib=96,100,102,103,105,106,105,104',
            f'PASS start={n} rows={n} child=42 signal=SIGUSR1 read=retry journal=wal integrity=ok',
        ]
    observations += ['journal=0', 'CHECK rows=3 journal=wal integrity=ok', 'reader=0', 'system=running']
    return ['CLOUD-CHECK shared=ok'] + [PREFIX + line for line in observations] + ['CLOUD-CHECK END']


class ServiceCheckTests(unittest.TestCase):
    def test_earlier_firmware_activation_rejects_an_otherwise_complete_database_run(self):
        saved = HERE.parent / 'results/thread-maintenance-20270101.json'
        comparison = json.loads(saved.read_bytes())
        self.assertEqual(comparison['result'], 'rejected')
        boots = comparison['boots']
        self.assertEqual(boots['linux']['pristine_sha256'], boots['keruba']['pristine_sha256'])
        for boot in boots.values():
            self.assertEqual(boot['status'], 0)
            self.assertNotIn('fwupd-refresh', boot['bootargs'])
            self.assertEqual(sum(line.startswith(PREFIX + 'PASS ') for line in boot['excerpts']), 5)
            self.assertIn(PREFIX + 'CHECK rows=5 journal=wal integrity=ok', boot['excerpts'])
        observe(boots['linux']['excerpts'], 5)
        failed = boots['keruba']['excerpts']
        self.assertNotIn(PREFIX + 'system=running', failed)
        self.assertIn('fwupd-refresh.service: Main process exited, code=exited, status=237/KEYRING', failed)
        with self.assertRaisesRegex(ValueError, 'fwupd-refresh'):
            observe(failed, 5)

    def test_timer_control_is_exact_and_does_not_suppress_failed_units(self):
        work = CHECK['WORK']
        command = ['qemu', '-append', 'root=/dev/vda', '-kernel', 'keruba']
        step, = work['timer_request'](command)
        self.assertEqual(command[2], 'root=/dev/vda systemd.mask=fwupd-refresh.timer')
        self.assertIn(b'LoadState', step[1])
        self.assertIn(b'ActiveState', step[1])
        with self.assertRaises(ValueError):
            work['timer_request'](command)
        observation = 'THREAD-FIXTURE masked inactive'
        lines = console()
        lines.insert(1, observation)
        self.assertEqual(work['timer_observation'](lines), 'fwupd-refresh.timer')
        for bad in (console(), lines + [observation], [observation] + console(),
                    lines[:1] + [observation] + lines[1:],
                    [line.replace('masked inactive', 'loaded active') for line in lines]):
            with self.assertRaises(ValueError):
                work['timer_observation'](bad)
        with self.assertRaisesRegex(ValueError, 'fwupd-refresh'):
            observe(lines + ['fwupd-refresh.service: Failed to set up kernel keyring'], 3)

    def test_handoff_requires_original_journal(self):
        source = observe(console(), 3)
        self.assertEqual(source['rows'], 3)
        self.assertFalse(source['handoff'])
        self.assertTrue(observe(console(True), 3, source)['handoff'])
        altered = [line.replace('96,100', '94,100') for line in console(True)]
        with self.assertRaisesRegex(ValueError, 'journal changed'):
            observe(altered, 3, source)
        with self.assertRaises(ValueError):
            observe(console(), 3, source)

    def test_status_and_counts_must_be_exact(self):
        for find, change in (
                ('start=2 exit=0', 'start=2 exit=1'), ('CHECK rows=3', 'CHECK rows=2'),
                ('system=running', 'system=degraded'), ('journal=0', 'journal=1'),
                ('reader=0', 'reader=1'), ('child=42', 'child=0'), ('read=retry', 'read=fail'),
                ('recovered=8', 'recovered=7'), ('limit=32', 'limit=31'),
                ('96,100,102,', '96,100,'), ('rss_max_kib=106', 'rss_max_kib=103')):
            with self.subTest(change=change), self.assertRaises(ValueError):
                observe([line.replace(find, change) for line in console()], 3)

    def test_drift(self):
        with self.assertRaisesRegex(ValueError, 'descriptor baseline'):
            observe([line.replace('fds=3', 'fds=4') if 'start=3' in line else line
                     for line in console()], 3)
        with self.assertRaisesRegex(ValueError, 'RSS growth'):
            observe([line.replace('106', '4197') for line in console()], 3)

    def test_order_and_boundaries(self):
        original = console()
        for lines in [original[:8] + original[9:],
                      original[:7] + original[7:9][::-1] + original[9:],
                      original + [original[3]], original[1:], original[:-1]]:
            with self.subTest(lines=len(lines)), self.assertRaises(ValueError):
                observe(lines, 3)

    def test_unit_and_generator_failures(self):
        for error in ('Traceback (most recent call last)', '[ FAILED ]',
                      '/lib/systemd/system-generators/example failed with exit status 1',
                      'Failed to start example', 'a.service: Failed to mount'):
            with self.subTest(error=error), self.assertRaises(ValueError):
                observe([error] + console(), 3)

    def test_compare_warnings_ignores_only_literal_source_echoes(self):
        reference = {'boots': [
            {'cpus': 1, 'system': 'linux', 'warnings': ['common']},
            {'cpus': 1, 'system': 'keruba', 'warnings': ['common', 'old', 'known']}]}
        echo = next('ubuntu# ' + data.decode().rstrip('\n')
                    for _, data in CHECK['drive'](3, False) if b'SQLite integrity check failed' in data)
        current = {'system': 'keruba', 'warnings': [echo, 'common', 'known', 'known']}
        self.assertEqual(CHECK['warnings'](current, reference, 1),
                         {'removed': ['old'], 'new': [], 'repeated': {'known': 1},
                          'only_vs_linux': ['known']})
        for entry in [echo + ' failed', 'ubuntu# unexpected warning', 'new error']:
            with self.subTest(entry=entry), self.assertRaises(ValueError):
                CHECK['warnings']({'system': 'keruba', 'warnings': [entry]}, reference, 1)
        with self.assertRaises(ValueError):
            CHECK['warnings'](current, reference, 4)


if __name__ == '__main__':
    unittest.main()
