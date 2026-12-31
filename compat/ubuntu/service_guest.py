#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run or check one persistent Ubuntu service workload inside the guest."""

import argparse
import asyncio
from contextlib import closing, contextmanager
import errno
import os
from pathlib import Path
import resource
import select
import selectors
import signal
import socket
import sqlite3
import subprocess
import sys

ROUNDS = 8
WARMUP = 2
FD_LIMIT = 32
RSS_BUDGET_KIB = 4096
SIGNAL_INTERVAL = 0.025
SIGNAL_ATTEMPTS = 80
CHILD_STATUS = 42
CHILD_OUTPUT = b'keruba-service-child\n'
PREFIX = 'KERUBA-SERVICE'


class ServiceError(RuntimeError):
    pass


def require(condition, detail):
    if not condition:
        raise ServiceError(detail)


def emit(message):
    print(f'{PREFIX} {message}', flush=True)


@contextmanager
def pipe():
    reader, writer = os.pipe()
    with os.fdopen(reader, 'rb', buffering=0) as read_end, \
            os.fdopen(writer, 'wb', buffering=0) as write_end:
        yield read_end, write_end


def check_socket():
    sender, receiver = socket.socketpair()
    with sender, receiver, selectors.DefaultSelector() as selector:
        selector.register(receiver, selectors.EVENT_READ)
        require(not selector.select(0), 'empty Unix socket reported readable')
        sender.sendall(b'ok')
        ready = selector.select(1)
        require(len(ready) == 1 and ready[0][0].fileobj is receiver
                and ready[0][1] == selectors.EVENT_READ,
                'selector did not report the receiving Unix socket')
        require(receiver.recv(4) == b'ok', 'Unix socket delivered unexpected data')


def check_child():
    child = subprocess.run(
        ['/bin/sh', '-c', "printf 'keruba-service-child\\n'; exit 42"],
        stdin=subprocess.DEVNULL, capture_output=True, timeout=5)
    require((child.returncode, child.stdout, child.stderr) == (CHILD_STATUS, CHILD_OUTPUT, b''),
            f'child returned status={child.returncode}, stdout={child.stdout!r}, stderr={child.stderr!r}')


def send_signals(parent, ack, writer):
    for _ in range(SIGNAL_ATTEMPTS):
        if select.select([ack], [], [], SIGNAL_INTERVAL)[0]:
            if os.read(ack, 1) == b'X' and os.write(writer, b'R') == 1:
                return 0
            return 2
        if os.getppid() != parent:
            return 2
        os.kill(parent, signal.SIGUSR1)
    return 3


def check_interrupted_read():
    # Python retries a read interrupted by a signal when its handler returns.
    # The sender withholds the only data byte until that handler acknowledges
    # the signal. Closing the writer on timeout makes a stuck read fail as EOF.
    armed = False
    seen = False

    def interrupted(_signum, _frame):
        nonlocal seen
        if armed and not seen:
            seen = True
            os.write(ack_write.fileno(), b'X')

    with pipe() as (reader, writer), pipe() as (ack_read, ack_write):
        previous = signal.signal(signal.SIGUSR1, interrupted)
        try:
            signal.siginterrupt(signal.SIGUSR1, True)
            parent = os.getpid()
            sender = os.fork()
            if sender == 0:
                status = 4
                try:
                    reader.close()
                    ack_write.close()
                    status = send_signals(parent, ack_read.fileno(), writer.fileno())
                finally:
                    os._exit(status)
            try:
                writer.close()
                ack_read.close()
                armed = True
                result = os.read(reader.fileno(), 1)
            finally:
                armed = False
                ack_write.close()
                reaped, status = os.waitpid(sender, 0)
            require(seen and result == b'R', f'blocked read returned {result!r}, handler={seen}')
            require(reaped == sender and status == 0, f'signal sender wait status={status}')
        finally:
            signal.signal(signal.SIGUSR1, previous)


def live_descriptors():
    directory = '/proc/self/fd' if sys.platform == 'linux' else '/dev/fd'
    descriptors = set()
    for name in os.listdir(directory):
        if not name.isdecimal():
            continue
        fd = int(name)
        try:
            os.fstat(fd)
        except OSError as error:
            if error.errno != errno.EBADF:
                raise
        else:
            # The fd used by listdir itself is already closed.
            descriptors.add(fd)
    return descriptors


def rss_kib():
    if sys.platform == 'darwin':
        return resource.getrusage(resource.RUSAGE_SELF).ru_maxrss // 1024
    with open('/proc/self/status', encoding='ascii') as status:
        for line in status:
            if line.startswith('VmRSS:'):
                _, size, unit = line.split()
                require(unit == 'kB' and int(size) > 0, f'invalid VmRSS line {line!r}')
                return int(size)
    raise ServiceError('missing process VmRSS')


def check_descriptors():
    original = resource.getrlimit(resource.RLIMIT_NOFILE)
    limit = min(original[0], FD_LIMIT) if original[0] != resource.RLIM_INFINITY else FD_LIMIT
    require(limit >= 8, f'RLIMIT_NOFILE too low for the descriptor test: {original[0]}')
    filled = []
    with pipe() as (reader, _writer):
        resource.setrlimit(resource.RLIMIT_NOFILE, (limit, original[1]))
        try:
            for _ in range(limit):
                try:
                    filled.append(os.dup(reader.fileno()))
                except OSError as error:
                    if error.errno != errno.EMFILE:
                        raise
                    break
            else:
                raise ServiceError('descriptor allocation did not hit the soft limit')
            require(bool(filled), 'no descriptor was available for the release and retry')
            released = filled.pop()
            os.close(released)
            recovered = os.dup(reader.fileno())
            filled.append(recovered)
            require(recovered == released, f'expected descriptor {released}, got {recovered}')
            require(os.fstat(recovered) == os.fstat(reader.fileno()),
                    'recovered descriptor does not refer to the original pipe')
        finally:
            try:
                for fd in filled:
                    os.close(fd)
            finally:
                resource.setrlimit(resource.RLIMIT_NOFILE, original)
    return limit


def payload(start):
    return f'ubuntu-service-start-{start:02d}'


def check_rows(connection, starts):
    expected = [(start, payload(start)) for start in range(1, starts + 1)]
    rows = connection.execute('SELECT start, payload FROM service_starts ORDER BY start').fetchall()
    require(rows == expected, f'database expected {starts} consecutive service rows, got {rows!r}')


def check_database(path, starts):
    uri = path.as_uri() + '?mode=ro'
    with closing(sqlite3.connect(uri, uri=True, timeout=2)) as connection:
        require(connection.execute('PRAGMA journal_mode').fetchone() == ('wal',),
                'database is not in WAL mode')
        check_rows(connection, starts)
        require(connection.execute('PRAGMA integrity_check').fetchall() == [('ok',)],
                'SQLite integrity check failed')


def prepare_database(path, start):
    if start != 1 or path.exists():
        check_database(path, start - 1)
        return
    with closing(sqlite3.connect(path, timeout=2)) as connection:
        require(connection.execute('PRAGMA journal_mode=WAL').fetchone() == ('wal',),
                'could not enable SQLite WAL')
        connection.execute('CREATE TABLE service_starts (start INTEGER PRIMARY KEY, payload TEXT NOT NULL)')
        connection.commit()


def insert_row(path, start, *, commit):
    with closing(sqlite3.connect(path, timeout=2)) as connection:
        require(connection.execute('PRAGMA journal_mode').fetchone() == ('wal',),
                'database left WAL mode')
        connection.execute('PRAGMA synchronous=FULL')
        connection.execute('BEGIN IMMEDIATE')
        check_rows(connection, start - 1)
        connection.execute('INSERT INTO service_starts VALUES (?, ?)', (start, payload(start)))
        check_rows(connection, start)
        if commit:
            connection.commit()
            require(connection.execute('PRAGMA wal_checkpoint(TRUNCATE)').fetchone() == (0, 0, 0),
                    'SQLite could not checkpoint the committed WAL')
        else:
            connection.rollback()


def run_service(path, start):
    emit(f'BEGIN start={start}')
    prepare_database(path, start)
    limits = set()
    baseline = live_descriptors()
    samples = []
    for iteration in range(1, ROUNDS + 1):
        emit(f'STEP start={start} iteration={iteration}')
        stage = 'Unix socket'
        try:
            check_socket()
            stage = 'subprocess'
            check_child()
            stage = 'asyncio timer'
            asyncio.run(asyncio.sleep(0.01))
            stage = 'blocked read'
            check_interrupted_read()
            stage = 'descriptor limit'
            limits.add(check_descriptors())
            stage = 'SQLite'
            insert_row(path, start, commit=False)
        except (OSError, ServiceError, sqlite3.Error, subprocess.SubprocessError) as error:
            raise ServiceError(f'iteration={iteration} stage={stage}: {error}') from error
        descriptors = live_descriptors()
        require(descriptors == baseline,
                f'iteration={iteration} fd baseline={sorted(baseline)} now={sorted(descriptors)}')
        samples.append(rss_kib())
    require(len(limits) == 1, f'descriptor pressure limits changed between rounds: {limits}')
    limit = limits.pop()
    measured = samples[WARMUP - 1:]
    require(max(measured) <= measured[0] + RSS_BUDGET_KIB,
            f'memory grew after warm-up: samples_kib={samples}')
    memory = 'peak-rss' if sys.platform == 'darwin' else 'vmrss'
    emit(f'RESOURCES start={start} rounds={ROUNDS} warmup={WARMUP} '
         f'fds={len(baseline)} limit={limit} recovered={ROUNDS} memory={memory} '
         f'rss_start_kib={measured[0]} rss_end_kib={measured[-1]} rss_max_kib={max(measured)} '
         f'rss_samples_kib={",".join(map(str, samples))}')
    insert_row(path, start, commit=True)
    check_database(path, start)
    require(live_descriptors() == baseline, 'SQLite checkpoint or read-only verification leaked a descriptor')
    emit(f'PASS start={start} rows={start} child={CHILD_STATUS} signal=SIGUSR1 read=retry journal=wal integrity=ok')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=('run', 'check'))
    parser.add_argument('database', type=Path)
    parser.add_argument('number', type=int)
    args = parser.parse_args(argv)
    if not args.database.is_absolute():
        parser.error('database must be an absolute path')
    if not 1 <= args.number <= 100:
        parser.error('number must be between 1 and 100')
    try:
        if args.action == 'run':
            run_service(args.database, args.number)
        else:
            check_database(args.database, args.number)
            emit(f'CHECK rows={args.number} journal=wal integrity=ok')
    except (OSError, ServiceError, sqlite3.Error, subprocess.SubprocessError) as error:
        emit(f'FAIL action={args.action} start={args.number}: {error}')
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
