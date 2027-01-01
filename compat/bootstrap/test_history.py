# SPDX-License-Identifier: MIT
"""Review the full-history guest experiment and disallow partial or inconsistent records."""

from copy import deepcopy
import json
from pathlib import Path
import shutil
import sys
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import history
from fixture import digest

BASE = HERE.parent / 'results/bootstrap-20270101'
SAVED = BASE / 'history/aarch64'


class FullHistoryTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.source = json.loads((BASE / 'cold/aarch64/cycle/record.json').read_text())
        self.record = json.loads((SAVED / 'record.json').read_text())
        self.control = (SAVED.parent / 'linux.txt').read_text()
        for path in SAVED.glob('*.txt'):
            shutil.copyfile(path, self.folder / path.name)

    def check(self, record):
        (self.folder / 'record.json').write_text(json.dumps(record))
        return history.check(self.folder, self.source, self.record['commit'], self.record['tree'], 822, self.control)

    def test_complete_public_history_and_the_same_host_report(self):
        self.assertEqual(self.check(self.record), self.record)
        self.control = 'an extra line\n' + self.control
        with self.assertRaisesRegex(ValueError, 'differs from the host'):
            self.check(self.record)

    def test_each_step_owns_its_results(self):
        for stage, old, new in (
            ('build', 'git clone --quiet ', 'git clone --depth=1 --quiet '),
            ('build', '\nfalse\n', '\ntrue\n'),
            ('build', 'Downloaded byteorder', 'Downloaded missing'),
            ('build', 'Compiling heapless', 'Compiling incorrect'),
            ('again', '\n822\n', '\n821\n'),
            ('again', self.control, self.control.partition('\n')[2]),
            ('again', 'Guest status 0', 'Guest status 1'),
        ):
            with self.subTest(stage=stage, text=old[:26]):
                record = deepcopy(self.record)
                path = self.folder / f'{stage}.serial.txt'
                text = (SAVED / path.name).read_text()
                self.assertIn(old, text)
                path.write_text(text.replace(old, new, 1))
                record['runs'][stage]['serial'] = digest(path)
                with self.assertRaises(ValueError):
                    self.check(record)
                path.write_text(text)

    def test_build_must_boot_its_own_disk_offline(self):
        for stage, key in (('build', 'target'), ('build', 'output'), ('build', 'crates'),
                           ('build', 'disk_before'), ('again', 'disk_before')):
            record = deepcopy(self.record)
            record['runs'][stage][key] = '0' * 64
            with self.subTest(stage=stage, key=key), self.assertRaises(ValueError):
                self.check(record)
        record = deepcopy(self.record)
        argv = record['runs']['again']['launch']['argv']
        argv[argv.index('-netdev') + 1] = 'user,id=net0,ipv6=off'
        with self.assertRaisesRegex(ValueError, 'different machine'):
            self.check(record)
