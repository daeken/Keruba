# SPDX-License-Identifier: MIT
"""Exercise timezone evidence parsing and guest cleanup without a VM."""
import json
import os
from pathlib import Path
import runpy
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'timezone_check.py'))
PREFIX = CHECK['PREFIX']
MARKERS = [PREFIX + message for message in CHECK['MARKERS']]
TIMERS = ['fstrim.timer'] + [f'fixture-timer-{index}.timer' for index in range(11)]
ARCHIVED = os.getenv('KERUBA_TIMEZONE_SERIAL')


def change(zone, timers=TIMERS, pid1=''):
    return [f'{pid1}Timezone has been changed (now: {zone}).'] + [
        f'{pid1}{timer}: Timezone change, recalculating next elapse.' for timer in timers]


def console(alternate='CDT', pid1=''):
    return [
        'CLOUD-CHECK shared=1 7f454c46 True',
        MARKERS[0], MARKERS[1], *change(alternate, pid1=pid1), MARKERS[2],
        MARKERS[3], *change('UTC', pid1=pid1), *MARKERS[4:],
        'CLOUD-CHECK END',
    ]


class TimezoneCheckTests(unittest.TestCase):
    def test_both_chicago_abbreviations_and_pid1_prefix(self):
        for zone in ('CDT', 'CST'):
            with self.subTest(zone=zone):
                actual = CHECK['observations'](console(zone, 'systemd[1]: '))
                self.assertEqual(actual['chicago']['abbreviation'], zone)
                self.assertEqual(actual['utc']['abbreviation'], 'UTC')
                self.assertEqual(actual['utc']['timer_count'], 12)
                self.assertTrue(actual['utc']['fstrim_recalculated'])
                self.assertTrue(actual['restored'])
                self.assertNotIn('fixture-timer', json.dumps(actual))

    def test_only_complete_serial_lines_count_as_pid1_output(self):
        lines = console()
        notice = lines.index(change('CDT')[0])
        echo = 'ubuntu# echo ' + repr(lines[notice])
        self.assertTrue(CHECK['observations'](lines[:notice] + [echo] + lines[notice:])['restored'])
        lines[notice] = echo
        with self.assertRaises(ValueError):
            CHECK['observations'](lines)

    def test_incomplete_duplicate_and_reordered_notifications_fail(self):
        expected = console()
        for original, modified in (
                ('CDT).', 'UTC).'),
                ('exit=0', 'exit=1'),
                ('logging=restored', 'logging=missing'),
                ('fstrim.timer:', 'other.timer:')):
            with self.subTest(modified=modified), self.assertRaises(ValueError):
                CHECK['observations']([line.replace(original, modified, 1) for line in expected])
        duplicate = change('CDT')[1]
        with self.assertRaises(ValueError):
            CHECK['observations'](expected[:4] + [duplicate] + expected[4:])
        with self.assertRaises(ValueError):
            CHECK['observations']([expected[0], expected[2], expected[1], *expected[3:]])
        with self.assertRaises(ValueError):
            CHECK['observations'](expected + [MARKERS[-1]])

    def test_same_number_of_different_timers_does_not_pass(self):
        lines = console()
        lines[-5] = 'different.timer: Timezone change, recalculating next elapse.'
        with self.assertRaisesRegex(ValueError, 'different timers'):
            CHECK['observations'](lines)

    def test_boot_record_omits_raw_debug_and_timer_names(self):
        record = {'warnings': ['runtime failure for private fixture name']}
        vm = SimpleNamespace(boot=lambda *args: (record, console()))
        CHECK['record_boot'](vm, 'linux')
        self.assertEqual(record['warning_count'], 1)
        report = json.dumps(record)
        self.assertNotIn('private fixture name', report)
        self.assertNotIn('fixture-timer', report)

    def test_paired_comparison_uses_timer_identity_and_allows_both_seasons(self):
        finished = []
        keruba = console('CST')

        def boot(label, system, steps):
            self.assertEqual(label, system)
            self.assertTrue(steps)
            return {'warnings': []}, console() if system == 'linux' else keruba

        vm = SimpleNamespace(boot=boot, finish=lambda *args: finished.append(args))
        CHECK['run'](vm)
        self.assertEqual(finished, [('timezone', HERE / 'timezone_guest.py')])
        keruba[:] = [line.replace('fixture-timer-0.timer', 'different.timer') for line in keruba]
        with self.assertRaisesRegex(ValueError, 'paired kernels recalculated different timers'):
            CHECK['run'](vm)
        self.assertEqual(len(finished), 1)

    def test_setup_warning_and_out_of_band_notice_are_errors(self):
        for problem in ('Failed to create timezone change event source: Bad file descriptor',
                        'Timezone has been changed (now: UTC).'):
            with self.subTest(problem=problem), self.assertRaises(ValueError):
                CHECK['observations']([problem] + console())

    @unittest.skipUnless(ARCHIVED, 'set KERUBA_TIMEZONE_SERIAL to a paired serial.bin log')
    def test_retained_serial_capture(self):
        lines = CHECK['WORK']['CHECK']['serial_lines'](Path(ARCHIVED).read_bytes())
        self.assertTrue(CHECK['observations'](lines)['restored'])


class TimezoneGuestTests(unittest.TestCase):
    def exercise(self, fail=False):
        guest = runpy.run_path(str(HERE / 'timezone_guest.py'))
        with tempfile.TemporaryDirectory() as directory:
            local, utc, chicago = [Path(directory) / name for name in ('localtime', 'utc', 'chicago')]
            local.symlink_to(utc)
            utc.touch()
            chicago.touch()
            records, sleeps = [], []
            settings = {'log-level': 'notice', 'log-target': 'journal-or-kmsg'}

            def systemctl(setting, *value):
                if value:
                    settings[setting], = value
                return settings[setting]

            def sleep(seconds):
                sleeps.append(seconds)
                if fail and len(sleeps) == 1:
                    raise RuntimeError('interrupted probe')

            replacements = {'LOCALTIME': str(local), 'UTC': str(utc), 'CHICAGO': str(chicago),
                            'systemctl': systemctl, 'record': records.append, 'time': SimpleNamespace(sleep=sleep)}
            with patch.dict(guest['main'].__globals__, replacements):
                if fail:
                    with self.assertRaisesRegex(RuntimeError, 'interrupted probe'):
                        guest['main']()
                else:
                    guest['main']()
            self.assertEqual(local.readlink(), utc)
            self.assertEqual(sleeps, [1.5, 1.5])
            self.assertEqual(settings, {'log-level': 'notice', 'log-target': 'journal-or-kmsg'})
            self.assertFalse(list(Path(directory).glob('localtime.keruba-*')))
            self.assertEqual('logging=restored' in records, not fail)

    def test_guest_restores_link_and_original_logging(self):
        self.exercise()

    def test_guest_restores_link_and_logging_when_alternate_probe_fails(self):
        self.exercise(fail=True)


if __name__ == '__main__':
    unittest.main()
