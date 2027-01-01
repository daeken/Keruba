# SPDX-License-Identifier: MIT
"""Private copies and restart behavior of the interactive developer shell."""
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import shell
from fixture import digest


class ShellTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.cycle = Path(temp.name) / 'cycle'
        base = self.cycle / 'second'
        base.mkdir(parents=True)
        self.image = base / 'root.img'
        self.image.write_bytes(b'input')
        kernel = base / 'kernel'
        kernel.write_bytes(b'kernel')
        self.source = dict(arch='aarch64', accel='hvf', commit='1' * 40, tree='2' * 40,
                           kernel=digest(kernel), runs={'second': {'disk_after': digest(self.image)}})
        self.folder = self.cycle.parent / 'workspace'
        self.disk = self.folder / 'root.img'
        self.args = SimpleNamespace(cycle=self.cycle, workspace=self.folder, resume=False, history=None,
                                    accel=None, outbound=False, qemu='qemu-system-aarch64')

    def launch(self, previous=b'input', following=b'saved', fail=False):
        real = subprocess.run

        def command(argv, **kwargs):
            if argv[0] != self.args.qemu:
                return real(argv, **kwargs)
            self.assertEqual(argv[argv.index('-accel') + 1], 'hvf')
            self.assertEqual('restrict=on' in argv[argv.index('-netdev') + 1], not self.args.outbound)
            block = json.loads(argv[argv.index('-blockdev') + 1])
            self.assertEqual(block['file']['filename'], str(self.disk))
            self.assertEqual(self.disk.read_bytes(), previous)
            self.disk.write_bytes(following)
            if fail:
                raise subprocess.CalledProcessError(1, argv)
            return subprocess.CompletedProcess(argv, 0)

        with patch.object(shell, 'SIZE', 5), patch.object(shell, 'filesystem') as fs, \
                patch.object(subprocess, 'run', command), patch('builtins.print'):
            shell.launch(self.args, self.source)
            self.assertEqual(fs.call_count, 2)
        self.assertEqual(self.image.read_bytes(), b'input')
        saved = json.loads((self.folder / 'session.json').read_text())
        self.assertEqual(saved['disk'], digest(self.disk))

    def test_restart_preserves_edits_and_requires_outbound_opt_in_each_time(self):
        self.args.outbound = True
        self.launch()
        with self.assertRaises(FileExistsError):
            self.launch()
        self.args.resume = True
        self.args.outbound = False
        self.launch(b'saved', b'later')
        self.assertEqual(self.disk.read_bytes(), b'later')

    def test_wrong_or_aliased_disk_cannot_be_booted(self):
        self.launch()
        self.args.resume = True
        for kind in ('edited', 'link', 'symlink'):
            self.disk.unlink()
            if kind == 'edited':
                self.disk.write_bytes(b'other')
            elif kind == 'link':
                os.link(self.image, self.disk)
            else:
                self.disk.symlink_to(self.image)
            with self.subTest(kind=kind), self.assertRaisesRegex(ValueError, 'workspace disk'):
                self.launch()
        self.assertEqual(self.image.read_bytes(), b'input')

    def test_failed_qemu_keeps_the_new_disk_without_certifying_it(self):
        with self.assertRaises(subprocess.CalledProcessError):
            self.launch(fail=True)
        self.assertEqual(self.disk.read_bytes(), b'saved')
        self.assertFalse((self.folder / 'session.json').exists())

    def test_full_history_binds_the_separate_checkout_and_report(self):
        archive = HERE.parent / 'results/bootstrap-20270101'
        source = json.loads((archive / 'cold/aarch64/cycle/record.json').read_text())
        run = self.cycle.parent / 'history'
        shutil.copytree(archive / 'history/aarch64', run / 'evidence')
        control = self.cycle.parent / 'control'
        shutil.copyfile(archive / 'history/linux.txt', control)
        head = json.loads((run / 'evidence/record.json').read_text())
        _, original, _ = shell.media(self.args, source)
        self.args.history = (run, control)
        directory, identity, accel = shell.media(self.args, source)
        self.assertEqual(directory, run / 'build')
        self.assertEqual(accel, 'hvf')
        self.assertEqual(identity['kernel'], original['kernel'])
        self.assertEqual(identity['commit'], head['commit'])
        self.assertEqual(identity['tree'], head['tree'])
        self.assertNotEqual(identity['commit'], original['commit'])
        self.assertNotEqual(identity['base'], original['base'])
        self.assertEqual(identity['base'], head['runs']['build']['disk_after'])
        control.write_text('extra line\n' + control.read_text())
        with self.assertRaisesRegex(ValueError, 'differs from the host'):
            shell.media(self.args, source)

    def test_differs_from_the_accepted_build(self):
        self.image.write_bytes(b'wrong')
        with self.assertRaisesRegex(ValueError, 'original build disk'):
            self.launch()
        self.assertFalse(self.folder.exists())


if __name__ == '__main__':
    unittest.main()
