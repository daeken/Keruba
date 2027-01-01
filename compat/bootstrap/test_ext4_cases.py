# SPDX-License-Identifier: MIT
"""Regression checks for the opt-in ext4 comparison. No VM required."""
import json
from pathlib import Path
import runpy
import sys
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import ext4_cases as cases
import native
from fixture import digest

SAVED = HERE.parent / 'results/bootstrap-20270101/x86_64'


class FixtureTests(unittest.TestCase):
    def setUp(self):
        self.source = json.loads((SAVED / 'cycle/record.json').read_text())
        self.source.setdefault('arch', 'x86_64')
        self.lib = native.check_record(SAVED / 'native', self.source)['lib']
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        for f in (SAVED / 'ext4').glob('*.*'):
            if f.suffix in ('.txt', '.json'):
                (self.folder / f.name).write_bytes(f.read_bytes())
        self.record = json.loads((self.folder / 'record.json').read_text())

    def check(self):
        (self.folder / 'record.json').write_text(json.dumps(self.record))
        return cases.check(self.folder, self.source, self.lib)

    def test_ignored_list_names_and_artifacts_match(self):
        names, images = self.check()
        self.assertEqual((len(names), len(images)), (15, 11))
        self.assertEqual(images['out-modern.img'], images['repeat.img'])
        self.assertEqual(len(set(images[x] for x in cases.CRASH)), 6)

    def test_fixture_list_must_match_the_tests_ignored_in_the_native_run(self):
        names, _ = self.check()
        self.lib['ignored_names'] = sorted(names)
        for run in self.record['runs'].values():
            run['lib'] = self.lib
        self.check()
        self.lib['ignored_names'][0] = 'different_test'
        with self.assertRaisesRegex(ValueError, 'fixture names differ'):
            self.check()

    def test_changed_outputs_or_test_names_fail_even_with_a_new_log_hash(self):
        f = self.folder / 'second.serial.txt'
        text = f.read_text()
        _, images = self.check()
        for before, after in (
            ('15 passed;', '14 passed;'),
            (cases.VFS + ': test', 'vfs::other: test'),
            ('recover_every_write_prefix ... ok', 'different_test ... ok'),
            (self.lib['sha256'], '0' * 64),
            (images['journal/mid-checkpoint.img'], '1' * 64),
            (self.record['inputs']['clean.img'], '2' * 64),
            ('Guest status 0', 'Guest status 1'),
        ):
            self.assertIn(before, text)
            f.write_text(text.replace(before, after, 1))
            self.record['runs']['second']['serial'] = digest(f)
            with self.subTest(before=before), self.assertRaises(ValueError):
                self.check()

    def test_disk_changes_or_missing_filesystem_pass_are_rejected(self):
        row = self.record['runs']['second']
        row['prepared'] = row['base']
        with self.assertRaisesRegex(ValueError, 'wrong media'):
            self.check()
        row['prepared'] = '0' * 64
        row['checks']['volume.img'] = row['checks']['volume.img'].replace('Pass 3:', 'missing:')
        with self.assertRaisesRegex(ValueError, 'failed ext4'):
            self.check()

    def test_each_fixture_disk_must_follow_the_matching_native_run(self):
        self.record['schema'] = 2
        for role, row in self.record['runs'].items():
            row['disk_after'] = ('7' if role == 'linux' else '8') * 64
        native_run = {'schema': 3, 'runs': {
            role: {'disk_after': row['base']} for role, row in self.record['runs'].items()}}
        bases = cases.inputs_for(native_run)

        def review(disks):
            (self.folder / 'record.json').write_text(json.dumps(self.record))
            return cases.check(self.folder, self.source, self.lib, disks=disks)

        self.assertEqual(len(review(bases)[0]), 15)
        with self.assertRaisesRegex(ValueError, 'wrong native test disk'):
            review({'linux': bases['second'], 'second': bases['linux']})
        with self.assertRaisesRegex(ValueError, 'wrong source'):
            review(None)
        row = self.record['runs']['second']
        row['disk_after'] = row['prepared']
        with self.assertRaisesRegex(ValueError, 'invalid output disk'):
            review(bases)

    def test_unexpected_disk_is_rejected_before_copying_or_applying_fixtures(self):
        disk = self.folder / 'input'
        disk.write_bytes(b'different test disk')
        dest = self.folder / 'private'
        with self.assertRaisesRegex(ValueError, 'unexpected native test disk'):
            cases.prepare(self.folder, disk, dest, None, self.lib, '0' * 64)
        self.assertFalse(dest.exists())

    def test_recovery_requires_the_same_crash_images_on_both_machines(self):
        _, images = self.check()
        self.assertEqual(cases.check_recovery(SAVED / 'recovery', self.source, images), 14)
        images['publication/before-commit.img'] = images['publication/after-commit.img']
        with self.assertRaisesRegex(ValueError, 'recovery inputs'):
            cases.check_recovery(SAVED / 'recovery', self.source, images)

    def test_recovery_profile_keeps_outbound_disabled(self):
        launcher = runpy.run_path(str(HERE.parents[1] / 'scripts/linux_disk.py'))
        for profile in (False, True):
            cmd = launcher['fixture_command']('qemu-system-x86_64', '/boot/kernel', None,
                                               Path('/root.img'), x86=True, accel='kvm',
                                               root=True, bootstrap=profile)
            self.assertNotIn('-initrd', cmd)
            self.assertNotIn(' quiet ', cmd[cmd.index('-append') + 1])
            if profile:
                self.assertEqual(cmd[cmd.index('-m') + 1], '3072M')
                self.assertEqual(cmd[cmd.index('-netdev') + 1], 'user,id=net0,restrict=on,ipv6=off')
                self.assertIn('virtio-rng-pci,disable-legacy=on,rng=rng0', cmd)
            else:
                self.assertEqual(cmd[cmd.index('-m') + 1], '512M')
                self.assertEqual(cmd[cmd.index('-nic') + 1], 'none')


if __name__ == '__main__':
    unittest.main()
