# SPDX-License-Identifier: MIT
"""Keep one service process alive through repeated SQLite worker lifetimes."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from importlib.util import module_from_spec, spec_from_file_location
import os
from pathlib import Path
import sqlite3
import sys
import threading
import time


# Load the same worker used by the short comparison, including all of its
# transaction, snapshot, thread-count and competing-writer assertions.
spec = spec_from_file_location('pool_guest', Path(__file__).with_name('pool_guest.py'))
pool = module_from_spec(spec)
spec.loader.exec_module(pool)
require = pool.require

BATCHES = 64
WARMUP = 8
BUDGET_KIB = 4096


def emit(message):
    print('KERUBA-STEADY', message, flush=True)


def resident():
    with open('/proc/self/status', encoding='ascii') as stream:
        for line in stream:
            if line.startswith('VmRSS:'):
                _, value, unit = line.split()
                require(unit == 'kB' and int(value) > 0, 'invalid resident size')
                return int(value)
    raise RuntimeError('missing resident size')


def batch(path, index):
    barrier = threading.Barrier(pool.WORKERS, timeout=pool.TIMEOUT)
    with ThreadPoolExecutor(max_workers=pool.WORKERS) as workers:
        tasks = [workers.submit(pool.work, path, index, i, barrier) for i in range(pool.WORKERS)]
        errors = [e for task in tasks if (e := task.exception()) is not None]
        if errors:
            raise next((e for e in errors if not isinstance(e, threading.BrokenBarrierError)), errors[0])
        tids = {task.result() for task in tasks}
        require(len(tids) == pool.WORKERS and os.getpid() not in tids, 'wrong thread identities')
    pool.joined()
    with closing(sqlite3.connect(path, isolation_level=None)) as db:
        pool.rows(db, (index + 1) * pool.WORKERS)
        require(db.execute('PRAGMA wal_checkpoint(TRUNCATE)').fetchone() == (0, 0, 0), 'checkpoint')


def verify(path):
    with closing(sqlite3.connect(path.as_uri() + '?mode=ro', uri=True)) as db:
        require(db.execute('PRAGMA journal_mode').fetchone() == ('wal',), 'lost WAL mode')
        require(db.execute('PRAGMA integrity_check').fetchall() == [('ok',)], 'integrity check')
        pool.rows(db, BATCHES * pool.WORKERS)


def run(path):
    require(not path.exists(), 'expected a fresh database')
    baseline = pool.descriptors()
    pool.joined()
    emit(f'start batches={BATCHES} workers={pool.WORKERS} fds={len(baseline)}')
    with closing(sqlite3.connect(path, isolation_level=None)) as db:
        require(db.execute('PRAGMA journal_mode=WAL').fetchone() == ('wal',), 'WAL setup')
        db.execute('CREATE TABLE requests (sequence INTEGER PRIMARY KEY, worker INTEGER, payload TEXT)')
        require(db.execute('PRAGMA wal_checkpoint(TRUNCATE)').fetchone() == (0, 0, 0), 'setup checkpoint')
    start = time.monotonic_ns()
    for index in range(BATCHES):
        batch(path, index)
        require(pool.descriptors() == baseline, 'worker descriptors changed')
        size = resident()
        n = index + 1
        emit(f'batch={n} rows={n * pool.WORKERS} threads=1 fds={len(baseline)} rss_kib={size}')
        if n == WARMUP:
            limit = size + BUDGET_KIB
        elif n > WARMUP:
            require(size <= limit, 'resident size outside budget')
    elapsed = time.monotonic_ns() - start
    verify(path)
    require(pool.descriptors() == baseline, 'observer descriptors changed')
    emit(f'committed={BATCHES * pool.WORKERS} integrity=ok elapsed_ns={elapsed}')


if __name__ == '__main__':
    action, database = sys.argv[1:]
    target = Path(database)
    if action == 'run':
        run(target)
    elif action == 'verify':
        verify(target)
        emit(f'read={BATCHES * pool.WORKERS} integrity=ok')
    else:
        raise SystemExit('use run or verify')
