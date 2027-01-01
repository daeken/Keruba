# SPDX-License-Identifier: MIT
"""Offline regression tests using the recorded one-line guest edit."""
from copy import deepcopy
import json
from pathlib import Path
import shutil
import sys
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import edit
from fixture import digest

SAVED = HERE.parent / 'results/bootstrap-20270101/full/x86_64'


class RebuildTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        self.source = json.loads((SAVED / 'cycle/record.json').read_text())
        self.record = json.loads((SAVED / 'edit/record.json').read_text())
        for path in (SAVED / 'edit').glob('*.txt'):
            shutil.copyfile(path, self.folder / path.name)

    def check(self, record):
        (self.folder / 'record.json').write_text(json.dumps(record))
        return edit.check(self.folder, self.source)

    def test_one_changed_line_and_two_distinct_kernels(self):
        record = self.check(self.record)
        declaration = edit.DECL
        sample = declaration + '\n' + edit.VERSION
        changed = edit.change(sample, record['token'])
        self.assertTrue(changed.endswith('\n' + edit.VERSION))
        self.assertEqual(changed.count(edit.label(record['token'])), 1)
        for text in ('', sample * 2, changed, sample + record['token']):
            with self.assertRaises(ValueError):
                edit.change(text, record['token'])
        for token in ('', None, 'xyz', 'a' * 15, '0' * 17, '0' * 15 + '/', 'a' * 16 + '\n'):
            with self.assertRaises(ValueError):
                edit.commands('edit', 'aarch64', token)
        for arch in ('aarch64', 'x86_64'):
            self.assertEqual('--x86_64' in edit.commands('edit', arch, record['token'])[9], arch == 'x86_64')

    def test_original_and_changed_disks_and_kernels_cannot_be_substituted(self):
        for stage in edit.STEPS:
            for key in ('input', 'disk_before', 'serial', 'e2fsck'):
                record = deepcopy(self.record)
                record['runs'][stage][key] = '0' * 64
                with self.subTest(stage=stage, key=key), self.assertRaises(ValueError):
                    self.check(record)
        for key in ('target', 'output', 'bytes'):
            record = deepcopy(self.record)
            record['runs']['restore'][key] = 1 if key == 'bytes' else record['marked_kernel']
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, 'compiler artifact'):
                self.check(record)
        record = deepcopy(self.record)
        record['marked_kernel'] = self.source['kernel']
        with self.assertRaisesRegex(ValueError, 'distinct output'):
            self.check(record)

    def test_each_version_must_come_from_the_right_boot_and_command(self):
        tagged = edit.label(self.record['token'])
        for stage, before, after in (
            ('edit', '-' + edit.DECL, '-other source'),
            ('edit', 'Compiling keruba-network', 'Fresh keruba-network'),
            ('edit', self.record['marked_kernel'], self.source['kernel']),
            ('restore', '\n' + tagged + '\n', '\n' + edit.VERSION + '\n'),
            ('restore', 'Linux version 6.12.121-keruba ' + tagged, 'Linux version 6.12.121-keruba'),
            ('restore', 'git restore --worktree', 'echo git restore --worktree'),
            ('boot', 'Guest status 0', 'Guest status 1'),
            ('boot', edit.VERSION, tagged),
            ('boot', self.source['tree'], '0' * 40),
        ):
            file = self.folder / f'{stage}.serial.txt'
            text = (SAVED / 'edit' / file.name).read_text()
            self.assertIn(before, text)
            file.write_text(text.replace(before, after, 1))
            record = deepcopy(self.record)
            record['runs'][stage]['serial'] = digest(file)
            with self.subTest(stage=stage, before=before), self.assertRaises(ValueError):
                self.check(record)
            file.write_text(text)


if __name__ == '__main__':
    unittest.main()
