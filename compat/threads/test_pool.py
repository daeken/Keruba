# SPDX-License-Identifier: MIT
"""Check real SQLite transactions locally and the paired console contract offline."""
from contextlib import closing
from importlib.util import module_from_spec, spec_from_file_location
from pathlib import Path
import json
import runpy
import sqlite3
import tempfile
import threading
import unittest
from unittest.mock import Mock, patch

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'pool.py'))
observe = CHECK['observations']
spec = spec_from_file_location('pool_guest', HERE / 'pool_guest.py')
guest = module_from_spec(spec)
spec.loader.exec_module(guest)


def console(handoff=False):
    start = ['fresh-boot'] if handoff else ['reload=0', 'start=0']
    end = ['journal=0', 'read=12 integrity=ok', 'reader=0', 'system=running']
    return ['CLOUD-CHECK shared=ok', *('KERUBA-POOL ' + entry for entry in start + CHECK['JOURNAL'] + end),
            'CLOUD-CHECK END']


class PublishedPoolTests(unittest.TestCase):
    def test_paired_database_and_journal_survive_the_other_kernel(self):
        path = HERE.parent / 'results/ubuntu-thread-pool-20261231.json'
        report = json.loads(path.read_bytes())
        self.assertEqual(report['schema'], 'keruba-ubuntu-thread-pool/1')
        self.assertEqual([(r['arch'], r['cpus']) for r in report['runs']],
                         [(arch, n) for arch in ('aarch64', 'x86_64') for n in (1, 4)])
        for run in report['runs']:
            self.assertEqual(run['workload'], 'thread-pool')
            boots = run['boots']
            self.assertEqual([b['case'] for b in boots],
                             ['linux', 'keruba', 'linux-to-keruba', 'keruba-to-linux'])
            for i, boot in enumerate(boots):
                with self.subTest(arch=run['arch'], cpus=run['cpus'], case=boot['case']):
                    prior = boots[i - 2] if i >= 2 else None
                    self.assertEqual(boot['system'], ('linux', 'keruba', 'keruba', 'linux')[i])
                    self.assertEqual(boot['before'], prior['after'] if prior else run['disk_sha256'])
                    self.assertNotEqual(boot['before'], boot['after'])
                    self.assertTrue(boot['e2fsck'])
                    self.assertEqual(boot['warning_changes']['new'], [])
                    self.assertEqual(boot['pool'], observe(console(bool(prior)), prior['pool'] if prior else None))


class PoolConsoleTests(unittest.TestCase):
    def test_previous_journal_is_required_and_must_match(self):
        first = observe(console())
        self.assertFalse(first['handoff'])
        other = observe(console(True), first)
        self.assertTrue(other['handoff'])
        self.assertEqual(first['journal_sha256'], other['journal_sha256'])
        with self.assertRaisesRegex(ValueError, 'journal changed'):
            observe(console(True), dict(first, journal_sha256='0' * 64))

    def test_incomplete_or_reordered_output(self):
        for handoff in (False, True):
            previous = observe(console()) if handoff else None
            lines = console(handoff)
            for index in range(len(lines)):
                with self.subTest(handoff=handoff, index=index), self.assertRaises(ValueError):
                    observe(lines[:index] + lines[index + 1:], previous)
            lines[4], lines[5] = lines[5], lines[4]
            with self.assertRaises(ValueError):
                observe(lines, previous)

    def test_resource_or_unit_failure_cannot_be_hidden_by_clean_exit(self):
        for key in ('start=0', 'busy=4', 'snapshots=12', 'threads=1', 'fds=stable',
                    'rows=12', 'reader=0', 'system=running'):
            with self.subTest(key=key), self.assertRaises(ValueError):
                observe([line.replace(key, 'bad') for line in console()])
        for bad in ('[ FAILED ] unrelated.service', 'Failed to start a.service',
                    'KERUBA-POOL start=0', 'Traceback (most recent call last)'):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                observe(console() + [bad])


class PoolDatabaseTests(unittest.TestCase):
    def setUp(self):
        root = self.enterContext(tempfile.TemporaryDirectory())
        self.path = Path(root) / 'pool.db'
        self.messages = []
        # Host tests also run on macOS, without the guest's Linux procfs.
        self.enterContext(patch.object(guest, 'count_threads', threading.active_count))
        self.fds = self.enterContext(patch.object(guest, 'descriptors', return_value={0, 1, 2}))
        self.enterContext(patch.object(guest, 'emit', self.messages.append))
        self.enterContext(patch.object(guest, 'TIMEOUT', 5))

    def test_transactions_checkpoint_and_independent_reader(self):
        guest.run(self.path)
        self.assertEqual(self.messages, CHECK['JOURNAL'])
        guest.verify(self.path)
        with self.assertRaisesRegex(RuntimeError, 'fresh database'):
            guest.run(self.path)
        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            db.execute("UPDATE requests SET payload='bad' WHERE sequence=7")
        with self.assertRaisesRegex(RuntimeError, 'wrong snapshot'):
            guest.verify(self.path)

    def test_busy_only_accepts_specific_error_and_no_transaction(self):
        db = Mock(in_transaction=False)
        with self.assertRaisesRegex(RuntimeError, 'two simultaneous writers'):
            guest.busy(db)
        error = sqlite3.OperationalError('fake')
        db.execute.side_effect = error
        error.sqlite_errorcode = sqlite3.SQLITE_READONLY
        with self.assertRaisesRegex(RuntimeError, 'wrong writer error'):
            guest.busy(db)
        error.sqlite_errorcode = sqlite3.SQLITE_BUSY
        db.in_transaction = True
        with self.assertRaisesRegex(RuntimeError, 'retained a transaction'):
            guest.busy(db)

    def test_worker_error_aborts_barrier_and_reports_cause(self):
        with patch.object(guest, 'busy', side_effect=RuntimeError('writer overlap')):
            with self.assertRaisesRegex(RuntimeError, 'writer overlap'):
                guest.run(self.path)
        self.assertEqual(threading.active_count(), 1)
        self.assertEqual(self.messages, CHECK['JOURNAL'][:1])

    def test_descriptor_drift_aborts_after_first_batch(self):
        self.fds.side_effect = [{0, 1, 2}, {0, 1, 2, 3}]
        with self.assertRaisesRegex(RuntimeError, 'descriptor open'):
            guest.run(self.path)
        self.assertEqual(self.messages, CHECK['JOURNAL'][:1])


if __name__ == '__main__':
    unittest.main()
