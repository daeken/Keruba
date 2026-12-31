# SPDX-License-Identifier: MIT
"""Exercise SQLite WAL recovery after a worker exits the entire process."""
from contextlib import closing
import os
from pathlib import Path
import sqlite3
import stat
import subprocess
import sys
import tempfile
import threading
import time


TIMEOUT = 30
EXIT_CODE = 23
PENDING = 32
PREFIX = 'KERUBA-WAL '
WORKER = 'worker=nonleader threads=3 committed=4 pending=32 spill=ok'


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def emit(message):
    print(PREFIX + message, flush=True)


def sidecar(path, suffix):
    return path.with_name(path.name + suffix)


def fresh(path):
    require(not any(os.path.lexists(sidecar(path, suffix))
                    for suffix in ('', '-wal', '-shm', '-journal')), 'expected a fresh database fixture')


def crashed_files(path):
    files = (path, sidecar(path, '-wal'), sidecar(path, '-shm'))
    for fixture, label in zip(files, ('database', 'WAL', 'SHM')):
        require(os.path.lexists(fixture), f'missing {label} file')
        info = fixture.lstat()
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_size > 0,
                f'invalid {label} file')
    require(not os.path.lexists(sidecar(path, '-journal')), 'unexpected rollback journal')
    return files


def connect(path, mode='rw'):
    return sqlite3.connect(path.as_uri() + '?mode=' + mode, uri=True, timeout=5, isolation_level=None)


def row(sequence):
    return sequence, f'keruba committed payload {sequence}'.encode('ascii')


def check_rows(db, count):
    actual = db.execute('SELECT sequence, payload FROM requests ORDER BY sequence').fetchmany(count + 1)
    require(actual == [row(i) for i in range(1, count + 1)],
            f'expected exactly {count} committed rows and payloads')


def integrity(db):
    require(db.execute('PRAGMA integrity_check').fetchall() == [('ok',)], 'integrity check failed')


def checkpoint(db):
    require(db.execute('PRAGMA wal_checkpoint(TRUNCATE)').fetchone() == (0, 0, 0), 'checkpoint failed')


def reader(path, ready, stop):
    with closing(connect(path)) as db:
        db.execute('BEGIN')
        check_rows(db, 0)
        ready.set()
        require(stop.wait(TIMEOUT), 'reader wait timed out')


def wait_for_join(main, worker):
    # Observe the leader inside the worker's join before the worker exits.
    deadline = time.monotonic() + TIMEOUT
    while time.monotonic() < deadline:
        frame = sys._current_frames().get(main.ident)
        while frame is not None:
            if frame.f_code is threading.Thread.join.__code__ and frame.f_locals['self'] is worker:
                return
            frame = frame.f_back
        time.sleep(0.001)
    raise RuntimeError('leader did not join the writer')


def writer(path, ready, observer):
    require(ready.wait(TIMEOUT), 'reader did not establish its snapshot')
    wal = sidecar(path, '-wal')
    with closing(connect(path)) as db:
        require(db.execute('PRAGMA journal_mode').fetchone() == ('wal',), 'lost WAL mode')
        db.execute('PRAGMA synchronous=FULL')
        db.execute('PRAGMA wal_autocheckpoint=0')
        db.execute('PRAGMA cache_size=8')
        db.execute('PRAGMA cache_spill=ON')
        db.execute('BEGIN IMMEDIATE')
        db.executemany('INSERT INTO requests VALUES (?, ?)', map(row, range(1, 5)))
        db.execute('COMMIT')
        committed_size = wal.stat().st_size
        require(committed_size > 32, 'committed rows did not reach the WAL')

        # Distinct payloads exceed the cache and force uncommitted pages into the WAL.
        db.execute('BEGIN IMMEDIATE')
        db.executemany('INSERT INTO requests VALUES (?, ?)',
                       ((i, f'pending {i:02d}\n'.encode('ascii') * 256) for i in range(101, 101 + PENDING)))
        require(db.in_transaction and wal.stat().st_size > committed_size, 'uncommitted WAL did not grow')
        require(db.execute('SELECT count(*) FROM requests').fetchone() == (4 + PENDING,), 'missing pending rows')
        main, worker = threading.main_thread(), threading.current_thread()
        wait_for_join(main, worker)
        require(observer.is_alive() and threading.active_count() == 3, 'expected three live threads')
        require(len({main.native_id, worker.native_id, observer.native_id}) == 3, 'wrong thread identities')
        emit(WORKER)
        os._exit(EXIT_CODE)


def child(path):
    fresh(path)
    path.touch(mode=0o600, exist_ok=False)
    with closing(connect(path)) as db:
        db.execute('PRAGMA page_size=4096')
        require(db.execute('PRAGMA journal_mode=WAL').fetchone() == ('wal',), 'WAL setup failed')
        db.execute('CREATE TABLE requests (sequence INTEGER PRIMARY KEY, payload BLOB NOT NULL)')
        checkpoint(db)

    ready, stop = threading.Event(), threading.Event()
    observer = threading.Thread(target=reader, args=(path, ready, stop), daemon=True)
    worker = threading.Thread(target=writer, args=(path, ready, observer), daemon=True)
    observer.start()
    worker.start()
    try:
        worker.join(TIMEOUT)
    finally:
        stop.set()
        observer.join(TIMEOUT)
    raise RuntimeError('writer returned without abrupt process exit')


def produce(path):
    fresh(path)
    command = [sys.executable, '-I', '-S', __file__, '_child', str(path)]
    result = subprocess.run(command, capture_output=True, text=True, timeout=2 * TIMEOUT + 5)
    require(result.returncode == EXIT_CODE and result.stdout == PREFIX + WORKER + '\n' and not result.stderr,
            f'unexpected child exit {result.returncode}\n{result.stdout}{result.stderr}')
    _, wal, shm = crashed_files(path)
    sidecars = (wal.read_bytes(), shm.read_bytes())
    with tempfile.TemporaryDirectory(dir=path.parent, prefix='.wal-main-') as scratch:
        copy = Path(scratch) / 'main.db'
        copy.write_bytes(path.read_bytes())
        with closing(connect(copy, 'ro&immutable=1')) as db:
            check_rows(db, 0)
    require(sidecars == (wal.read_bytes(), shm.read_bytes()), 'main-file check changed the sidecars')
    emit(WORKER)
    emit('child=23 main-rows=0 wal=present shm=present')


def recover(path):
    _, wal, _ = crashed_files(path)
    with closing(connect(path)) as db:
        require(db.execute('PRAGMA journal_mode').fetchone() == ('wal',), 'lost WAL mode')
        check_rows(db, 4)
        integrity(db)
        emit('recovered=4 pending=0 integrity=ok')

        db.execute('PRAGMA synchronous=FULL')
        db.execute('INSERT INTO requests VALUES (?, ?)', row(5))
        checkpoint(db)
        require(wal.stat().st_size == 0, 'checkpoint did not truncate the WAL')

    with closing(connect(path, 'ro&immutable=1')) as db:
        check_rows(db, 5)
        integrity(db)
    emit('persisted=5 checkpoint=truncate integrity=ok')


if __name__ == '__main__':
    if len(sys.argv) != 3 or sys.argv[1] not in ('produce', 'recover', '_child'):
        raise SystemExit(f'usage: {Path(sys.argv[0]).name} (produce|recover) DATABASE')
    action, database = sys.argv[1:]
    {'produce': produce, 'recover': recover, '_child': child}[action](Path(database).absolute())
