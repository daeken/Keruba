# SPDX-License-Identifier: MIT
"""Exercise repeated SQLite workers and validate the saved service dialogue."""

from contextlib import closing, contextmanager
from importlib.util import module_from_spec, spec_from_file_location
from pathlib import Path
import runpy
import sqlite3
import tempfile
import threading
import unittest
from unittest.mock import patch


HERE = Path(__file__).resolve().parent
C = runpy.run_path(str(HERE / 'steady.py'))
observe = C['observations']
spec = spec_from_file_location('steady_guest', C['GUEST'])
guest = module_from_spec(spec)
spec.loader.exec_module(guest)


def console(handoff=False):
    start = ['fresh-boot'] if handoff else ['reload=0', 'start=0']
    journal = ['start batches=64 workers=4 fds=3',
               *(f'batch={i} rows={4*i} threads=1 fds=3 rss_kib={12000+i}' for i in range(1, 65)),
               'committed=256 integrity=ok elapsed_ns=321000000']
    end = ['journal=0', 'read=256 integrity=ok', 'reader=0', 'system=running']
    return ['CLOUD-CHECK shared=ok', *('KERUBA-STEADY ' + s for s in start + journal + end),
            'CLOUD-CHECK END']


class MonitorTests(unittest.TestCase):
    def test_slow_copy_cannot_consume_the_monitor_connection_timeout(self):
        events = []
        case = Path('private')

        @contextmanager
        def monitor(directory, timeout):
            events.append(('monitor', directory, timeout))
            yield ['-qmp', 'unix:monitor']

        def launch(directory, command, timeout, requests, before, *, sync=True):
            events.append(('launch', directory, command, timeout, requests, before, sync))

        def flush(path):
            events.append(('sync', path))

        def run():
            C['Timings']().launch(case, ['qemu'], 120, [b'input'], 'original')

        with patch.dict(C['LATENCY'], recording=monitor), \
                patch.dict(C['WORK']['CHECK'], sync_copy=flush, launch_case=launch):
            run()
            self.assertEqual(events, [
                ('sync', case / 'root.img'), ('monitor', case, 120),
                ('launch', case, ['qemu', '-qmp', 'unix:monitor'], 120, [b'input'], 'original', False)])
            events.clear()

            def fail(path):
                raise OSError('host disk')

            with patch.dict(C['WORK']['CHECK'], sync_copy=fail), self.assertRaisesRegex(OSError, 'host disk'):
                run()
            self.assertEqual(events, [])


class ConsoleTests(unittest.TestCase):
    def test_handoff_checks_all_journal_samples(self):
        prior = observe(console())
        self.assertEqual(prior['rss_kib'], list(range(12001, 12065)))
        self.assertEqual(prior['committed'], 256)
        self.assertEqual(prior['elapsed_ns'], 321000000)
        self.assertEqual(observe(console(True), prior), dict(prior, handoff=True))
        for key in ['12003', '12064', '321000000']:
            changed = [line.replace(key, str(int(key) + 1)) for line in console(True)]
            with self.assertRaisesRegex(ValueError, 'journal changed'):
                observe(changed, prior)

    def test_missing_changed_or_duplicate_result(self):
        lines = console()
        for i in range(1, len(lines) - 1):
            with self.subTest(line=i), self.assertRaises(ValueError):
                observe(lines[:i] + lines[i + 1:])
        for key in ('start=0', 'workers=4', 'rows=108', 'threads=1', 'committed=256', 'read=256',
                    'reader=0', 'system=running', 'elapsed_ns=321000000'):
            with self.subTest(key=key), self.assertRaises(ValueError):
                observe([s.replace(key, 'wrong') for s in lines])
        for extra in ('KERUBA-STEADY reader=0', '[ FAILED ] other.service', 'Traceback (most recent call last)'):
            with self.assertRaises(ValueError):
                observe(lines + [extra])
        lines[19] = lines[19].replace('fds=3', 'fds=4')
        with self.assertRaisesRegex(ValueError, 'batch 16'):
            observe(lines)

    def test_use_eighth_reading_as_reference_and_check_intermediate_peaks(self):
        lines = [s.replace('12001', '24000').replace('12038', '16104') for s in console()]
        observe(lines)
        with self.assertRaisesRegex(ValueError, 'RSS growth'):
            observe([s.replace('16104', '16105') for s in lines])

    def test_console_sends_the_real_worker_and_fresh_unit_only_once(self):
        for handoff in (False, True):
            commands = [data for _, data in C['drive'](handoff)]
            self.assertTrue(all(len(c) < 512 and c.count(b'\n') == 1 for c in commands))
            self.assertEqual(sum(b' > /run/pool_guest.py' in c for c in commands), 1)
            self.assertEqual(sum(b' > /run/steady_guest.py' in c for c in commands), 1)
            self.assertEqual(sum(c.startswith(b'systemctl start ') for c in commands), int(not handoff))
        self.assertEqual((guest.BATCHES, guest.pool.WORKERS, guest.WARMUP, guest.BUDGET_KIB),
                         tuple(C[k] for k in ('BATCHES', 'WORKERS', 'WARMUP', 'BUDGET')))


class ServiceTests(unittest.TestCase):
    def setUp(self):
        self.path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'service.db'
        self.messages = []
        self.enterContext(patch.object(guest, 'emit', self.messages.append))
        self.enterContext(patch.object(guest, 'BATCHES', 4))
        self.enterContext(patch.object(guest, 'WARMUP', 2))
        self.enterContext(patch.object(guest.pool, 'count_threads', threading.active_count))
        self.enterContext(patch.object(guest.pool, 'TIMEOUT', 5))
        self.fds = self.enterContext(patch.object(guest.pool, 'descriptors', return_value={0, 1, 2}))
        self.rss = self.enterContext(patch.object(guest, 'resident', return_value=10000))

    def test_real_workers_and_fresh_reader(self):
        guest.run(self.path)
        guest.verify(self.path)
        self.assertEqual(self.messages[4], 'batch=4 rows=16 threads=1 fds=3 rss_kib=10000')
        with closing(sqlite3.connect(self.path)) as db:
            db.execute("UPDATE requests SET payload='different' WHERE sequence=12")
            db.commit()
        with self.assertRaisesRegex(RuntimeError, 'wrong snapshot'):
            guest.verify(self.path)

    def test_worker_closes_wrong_descriptor_even_if_count_unchanged(self):
        self.fds.side_effect = [{0, 1, 2}, {0, 1, 2}, {0, 1, 3}]
        with self.assertRaisesRegex(RuntimeError, 'descriptors changed'):
            guest.run(self.path)

    def test_guest_stops_if_over_budget(self):
        self.rss.side_effect = [18000, 10000, 14097, 10000]
        with self.assertRaisesRegex(RuntimeError, 'resident size'):
            guest.run(self.path)
        self.assertEqual(len(self.messages), 4)
