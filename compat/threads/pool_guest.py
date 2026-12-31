# SPDX-License-Identifier: MIT
"""Exercise an Ubuntu service with a pool of threads sharing a SQLite WAL."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import errno
import os
from pathlib import Path
import sqlite3
import sys
import threading
import time


WORKERS = 4
BATCHES = 3
TIMEOUT = 60


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def emit(message):
    print('KERUBA-POOL', message, flush=True)


def descriptors():
    live = set()
    for name in os.listdir('/proc/self/fd'):
        if not name.isdecimal():
            continue
        try:
            os.fstat(int(name))
        except OSError as error:
            # The descriptor used by listdir has already closed.
            if error.errno != errno.EBADF:
                raise
        else:
            live.add(int(name))
    return live


def count_threads():
    with open('/proc/self/status', encoding='ascii') as stream:
        return int(next(line.split()[1] for line in stream if line.startswith('Threads:')))


def joined():
    until = time.monotonic() + 5
    while count_threads() != 1:
        require(time.monotonic() < until, 'a joined thread stayed visible')
        time.sleep(0.001)
    require(threading.active_count() == 1, 'a pool worker survived shutdown')


def row(index):
    writer = (index - 1) % WORKERS
    return index, writer, f'request {index} handled by worker {writer}'


def rows(db, count):
    actual = db.execute('SELECT sequence, worker, payload FROM requests ORDER BY sequence').fetchall()
    require(actual == [row(i) for i in range(1, count + 1)], f'wrong snapshot for {count} rows: {actual!r}')


def busy(db):
    try:
        db.execute('BEGIN IMMEDIATE')
    except sqlite3.OperationalError as error:
        require(error.sqlite_errorcode == sqlite3.SQLITE_BUSY, f'wrong writer error: {error!r}')
        require(not db.in_transaction, 'busy connection retained a transaction')
    else:
        raise RuntimeError('two simultaneous writers')


def work(path, batch, slot, barrier):
    try:
        with closing(sqlite3.connect(path, timeout=15, isolation_level=None)) as db:
            require(db.execute('PRAGMA journal_mode').fetchone() == ('wal',), 'worker lost WAL mode')
            db.execute('PRAGMA synchronous=FULL')
            db.execute('PRAGMA busy_timeout=0')
            barrier.wait()
            require(count_threads() == WORKERS + 1, 'wrong worker count')
            for writer in range(WORKERS):
                index = batch * WORKERS + writer + 1
                if slot == writer:
                    db.execute('BEGIN IMMEDIATE')
                    db.execute('INSERT INTO requests VALUES (?, ?, ?)', row(index))
                    rows(db, index)
                barrier.wait()
                if slot != writer:
                    # The next writer must first fail while this writer
                    # holds the lock. Its own turn exercises recovery.
                    if slot == (writer + 1) % WORKERS:
                        busy(db)
                    db.execute('BEGIN')
                    rows(db, index - 1)
                barrier.wait()
                if slot == writer:
                    db.execute('COMMIT')
                barrier.wait()
                if slot != writer:
                    # A reader with a snapshot still sees the old values.
                    rows(db, index - 1)
                    db.execute('COMMIT')
                rows(db, index)
                barrier.wait()
            return threading.get_native_id()
    except BaseException:
        barrier.abort()
        raise


def verify(path):
    with closing(sqlite3.connect(path.as_uri() + '?mode=ro', uri=True)) as db:
        require(db.execute('PRAGMA journal_mode').fetchone() == ('wal',), 'lost WAL mode')
        require(db.execute('PRAGMA integrity_check').fetchall() == [('ok',)], 'integrity check')
        rows(db, WORKERS * BATCHES)


def run(path):
    require(not path.exists(), 'expected a fresh database')
    baseline = descriptors()
    joined()
    emit('start workers=4 batches=3')
    with closing(sqlite3.connect(path, isolation_level=None)) as db:
        require(db.execute('PRAGMA journal_mode=WAL').fetchone() == ('wal',), 'WAL setup')
        db.execute('CREATE TABLE requests (sequence INTEGER PRIMARY KEY, worker INTEGER, payload TEXT)')
        require(db.execute('PRAGMA wal_checkpoint(TRUNCATE)').fetchone() == (0, 0, 0), 'setup checkpoint')
    for batch in range(BATCHES):
        barrier = threading.Barrier(WORKERS, timeout=TIMEOUT)
        with ThreadPoolExecutor(max_workers=WORKERS) as pool:
            tasks = [pool.submit(work, path, batch, slot, barrier) for slot in range(WORKERS)]
            # Report the originating error even when a peer has already
            # seen the broken barrier.
            failures = [e for task in tasks if (e := task.exception()) is not None]
            if failures:
                raise next((e for e in failures if not isinstance(e, threading.BrokenBarrierError)), failures[0])
            tids = {task.result() for task in tasks}
            require(len(tids) == WORKERS and os.getpid() not in tids, 'worker identity')
        joined()
        with closing(sqlite3.connect(path, isolation_level=None)) as db:
            rows(db, (batch + 1) * WORKERS)
            require(db.execute('PRAGMA wal_checkpoint(TRUNCATE)').fetchone() == (0, 0, 0), 'checkpoint')
        require(descriptors() == baseline, 'pool left a descriptor open')
        emit(f'batch={batch + 1} rows={(batch + 1) * WORKERS} busy=4 snapshots=12 threads=1 fds=stable')
    verify(path)
    require(descriptors() == baseline, 'observer leaked a descriptor')
    emit('committed=12 integrity=ok')


if __name__ == '__main__':
    action, database = sys.argv[1:]
    target = Path(database)
    if action == 'run':
        run(target)
    elif action == 'verify':
        verify(target)
        emit('read=12 integrity=ok')
    else:
        raise SystemExit('use run or verify')
