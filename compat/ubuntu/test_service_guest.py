# SPDX-License-Identifier: MIT
from contextlib import closing, redirect_stdout
import errno
import io
import os
from pathlib import Path
import resource
import runpy
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).with_name('service_guest.py')
GUEST = runpy.run_path(str(SCRIPT))
IMPLEMENTATION = GUEST['run_service'].__globals__
NATIVE = sys.platform in ('darwin', 'linux')


@unittest.skipUnless(NATIVE, 'requires POSIX descriptor limits, signals and fork')
class ServiceGuestTests(unittest.TestCase):
    def invoke(self, action, database, number):
        return subprocess.run(
            [sys.executable, '-I', '-S', str(SCRIPT), action, str(database), str(number)],
            capture_output=True, text=True, timeout=20)

    def test_three_fresh_processes_and_read_only_handoff(self):
        with tempfile.TemporaryDirectory() as folder:
            database = Path(folder) / 'service.db'
            for start in (1, 2, 3):
                run = self.invoke('run', database, start)
                self.assertEqual(run.returncode, 0, (run.stdout, run.stderr))
                lines = run.stdout.splitlines()
                self.assertEqual(lines[0], f'KERUBA-SERVICE BEGIN start={start}')
                self.assertEqual(
                    lines[-1], f'KERUBA-SERVICE PASS start={start} rows={start} child=42 '
                               'signal=SIGUSR1 read=retry journal=wal integrity=ok')
                resources, = (line for line in lines if line.startswith('KERUBA-SERVICE RESOURCES '))
                fields = dict(field.split('=', 1) for field in resources.split()[2:])
                self.assertEqual(int(fields['rounds']), GUEST['ROUNDS'])
                self.assertEqual(fields['rounds'], fields['recovered'])
                self.assertLessEqual(int(fields['limit']), GUEST['FD_LIMIT'])
                self.assertLessEqual(int(fields['rss_max_kib']) - int(fields['rss_start_kib']),
                                     GUEST['RSS_BUDGET_KIB'])

            before = database.read_bytes()
            checked = self.invoke('check', database, 3)
            self.assertEqual(checked.returncode, 0, (checked.stdout, checked.stderr))
            self.assertEqual(checked.stdout, 'KERUBA-SERVICE CHECK rows=3 journal=wal integrity=ok\n')
            self.assertEqual(database.read_bytes(), before)
            wrong = self.invoke('check', database, 2)
            self.assertEqual(wrong.returncode, 1)
            self.assertIn('expected 2 consecutive service rows', wrong.stdout)
            self.assertEqual(database.read_bytes(), before)

    def test_missing_start_does_not_create_the_database(self):
        with tempfile.TemporaryDirectory() as folder:
            database = Path(folder) / 'missing.db'
            run = self.invoke('run', database, 2)
            self.assertEqual(run.returncode, 1, (run.stdout, run.stderr))
            self.assertIn('KERUBA-SERVICE FAIL action=run start=2:', run.stdout)
            self.assertFalse(database.exists())

    def test_read_without_handler_cannot_pass(self):
        def sender(_parent, _ack, writer):
            os.write(writer, b'R')
            return 0

        with patch.dict(IMPLEMENTATION, send_signals=sender):
            with self.assertRaisesRegex(GUEST['ServiceError'], 'handler=False'):
                GUEST['check_interrupted_read']()

    def test_missing_acknowledgment_causes_eof(self):
        with patch.dict(IMPLEMENTATION, SIGNAL_ATTEMPTS=0):
            with self.assertRaisesRegex(GUEST['ServiceError'], 'blocked read returned'):
                GUEST['check_interrupted_read']()

    def test_descriptor_limit_and_inventory_restored_after_retry_failure(self):
        original = resource.getrlimit(resource.RLIMIT_NOFILE)
        before = GUEST['live_descriptors']()
        duplicate = os.dup
        attempts = 0

        def fail_retry(fd):
            nonlocal attempts
            attempts += 1
            if attempts == 1:
                return duplicate(fd)
            if attempts == 2:
                raise OSError(errno.EMFILE, 'synthetic descriptor ceiling')
            raise OSError(errno.EIO, 'synthetic retry failure')

        with patch.object(os, 'dup', side_effect=fail_retry):
            with self.assertRaises(OSError) as caught:
                GUEST['check_descriptors']()
        self.assertEqual(caught.exception.errno, errno.EIO)
        self.assertEqual(attempts, 3)
        self.assertEqual(resource.getrlimit(resource.RLIMIT_NOFILE), original)
        self.assertEqual(GUEST['live_descriptors'](), before)

    def test_memory_growth_prevents_commit(self):
        warmup, rounds = GUEST['WARMUP'], GUEST['ROUNDS']
        samples = [10] * warmup + [GUEST['RSS_BUDGET_KIB'] + 11] * (rounds - warmup)
        with tempfile.TemporaryDirectory() as folder:
            database = Path(folder) / 'service.db'
            with patch.dict(IMPLEMENTATION, rss_kib=lambda: samples.pop(0)), \
                    redirect_stdout(io.StringIO()):
                with self.assertRaisesRegex(GUEST['ServiceError'], 'memory grew after warm-up'):
                    GUEST['run_service'](database, 1)
            with closing(sqlite3.connect(database)) as connection:
                self.assertEqual(connection.execute('SELECT * FROM service_starts').fetchall(), [])


if __name__ == '__main__':
    unittest.main()
