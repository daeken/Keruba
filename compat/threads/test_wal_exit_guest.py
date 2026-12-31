# SPDX-License-Identifier: MIT
"""Check the isolated WAL exit and recovery commands on the host."""
from contextlib import closing
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest


GUEST = Path(__file__).with_name('wal_exit_guest.py').resolve()
PRODUCE = [
    'KERUBA-WAL worker=nonleader threads=3 committed=4 pending=32 spill=ok',
    'KERUBA-WAL child=23 main-rows=0 wal=present shm=present',
]
RECOVER = [
    'KERUBA-WAL recovered=4 pending=0 integrity=ok',
    'KERUBA-WAL persisted=5 checkpoint=truncate integrity=ok',
]


class WalExitTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.path = self.root / 'fixture #% wal.db'
        self.wal = self.root / (self.path.name + '-wal')
        self.shm = self.root / (self.path.name + '-shm')

    def invoke(self, action):
        return subprocess.run([sys.executable, '-I', '-S', str(GUEST), action, str(self.path)],
                              capture_output=True, text=True, timeout=75)

    def accept(self, action, markers):
        result = self.invoke(action)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, '')
        self.assertEqual(result.stdout.splitlines(), markers)

    def reject(self, action, message):
        result = self.invoke(action)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, '')
        self.assertIn(message, result.stderr)

    def test_exit_recovery_and_truncated_checkpoint(self):
        self.accept('produce', PRODUCE)
        self.assertEqual(set(self.root.iterdir()), {self.path, self.wal, self.shm})
        self.assertIn(b'pending 101\n', self.wal.read_bytes())
        self.assertGreater(self.shm.stat().st_size, 0)
        uri = self.path.as_uri() + '?mode=ro&immutable=1'
        with closing(sqlite3.connect(uri, uri=True)) as db:
            self.assertEqual(db.execute('SELECT count(*) FROM requests').fetchone(), (0,))

        self.accept('recover', RECOVER)
        self.assertEqual(set(self.root.iterdir()), {self.path})
        with closing(sqlite3.connect(uri, uri=True)) as db:
            self.assertEqual(db.execute('SELECT * FROM requests ORDER BY sequence').fetchall(), [
                (1, b'keruba committed payload 1'), (2, b'keruba committed payload 2'),
                (3, b'keruba committed payload 3'), (4, b'keruba committed payload 4'),
                (5, b'keruba committed payload 5'),
            ])

    def test_produce_requires_unused_fixture_paths(self):
        for path in (self.path, self.wal, self.shm, self.root / (self.path.name + '-journal')):
            with self.subTest(path=path.name):
                path.write_bytes(b'keep this file')
                self.reject('produce', 'expected a fresh database fixture')
                self.assertEqual(set(self.root.iterdir()), {path})
                self.assertEqual(path.read_bytes(), b'keep this file')
                path.unlink()

    def test_recover_requires_database_and_both_sidecars(self):
        self.accept('produce', PRODUCE)
        for path, label in ((self.path, 'database'), (self.wal, 'WAL'), (self.shm, 'SHM')):
            with self.subTest(label=label):
                contents = path.read_bytes()
                present = {file: file.read_bytes() for file in self.root.iterdir() if file != path}
                path.unlink()
                self.reject('recover', f'missing {label} file')
                self.assertEqual({file: file.read_bytes() for file in self.root.iterdir()}, present)
                path.write_bytes(contents)

    def test_recover_rejects_changed_payload(self):
        self.accept('produce', PRODUCE)
        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            db.execute("UPDATE requests SET payload = x'00' WHERE sequence = 2")
            self.reject('recover', 'expected exactly 4 committed rows and payloads')
            self.assertEqual(db.execute('SELECT sequence FROM requests ORDER BY sequence').fetchall(),
                             [(1,), (2,), (3,), (4,)])

    def test_recover_rejects_a_missing_committed_row(self):
        self.accept('produce', PRODUCE)
        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            db.execute('DELETE FROM requests WHERE sequence = 3')
            self.reject('recover', 'expected exactly 4 committed rows and payloads')

    def test_recover_rejects_an_unexpected_committed_row(self):
        self.accept('produce', PRODUCE)
        with closing(sqlite3.connect(self.path, isolation_level=None)) as db:
            db.execute("INSERT INTO requests VALUES (101, x'00')")
            self.reject('recover', 'expected exactly 4 committed rows and payloads')


if __name__ == '__main__':
    unittest.main()
