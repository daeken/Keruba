# SPDX-License-Identifier: MIT
"""nbdkit Python plugin for one private disk created by mount_delay.py."""

import json
import os
from pathlib import Path
import stat
import time

API_VERSION = 2
# Delay a reply only after the backing operation has completed.
DELAYS = {'control': ('flush', 0), 'short': ('flush', 4000),
          'write': ('write', 3000), 'flush': ('flush', 32000)}
settings = {}


def config(key, value):
    if key not in ('case', 'mode') or key in settings:
        raise ValueError('unexpected plugin setting')
    settings[key] = value


def open(readonly):
    folder = Path(settings['case'])
    if readonly or not folder.is_absolute() or settings['mode'] not in DELAYS:
        raise ValueError('expected a private writable test case')
    fd = os.open(folder / 'root.img', os.O_RDWR | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_size != 2 << 30:
            raise ValueError('expected one private 2 GiB image')
        trace = (folder / 'requests.jsonl').open('x')
    except BaseException:
        os.close(fd)
        raise
    return dict(fd=fd, trace=trace, mode=settings['mode'], reads=0, writes=0, flushes=0)


def get_size(handle):
    return os.fstat(handle['fd']).st_size


def pread(handle, buf, offset, flags):
    buf[:] = os.pread(handle['fd'], len(buf), offset)
    handle['reads'] += 1


def event(handle, **record):
    counts = {name: handle[name] for name in ('reads', 'writes', 'flushes')}
    print(json.dumps(dict(record, **counts), sort_keys=True), file=handle['trace'], flush=True)


def reply(handle, operation, start, size=0, offset=0):
    finished = time.monotonic_ns()
    selected, delay_ms = DELAYS[handle['mode']]
    if operation != selected:
        delay_ms = 0
    if delay_ms:
        time.sleep(delay_ms / 1000)
    event(handle, op=operation, start_ns=start, done_ns=finished, reply_ns=time.monotonic_ns(),
          delay_ms=delay_ms, size=size, offset=offset)


def pwrite(handle, buf, offset, flags):
    start = time.monotonic_ns()
    if os.pwrite(handle['fd'], buf, offset) != len(buf):
        raise OSError('short write')
    if flags:
        os.fsync(handle['fd'])
    handle['writes'] += 1
    if handle['writes'] == 1:
        reply(handle, 'write', start, len(buf), offset)


def flush(handle, flags):
    start = time.monotonic_ns()
    os.fsync(handle['fd'])
    handle['flushes'] += 1
    if handle['flushes'] == 1:
        reply(handle, 'flush', start)


def close(handle):
    os.close(handle['fd'])
    try:
        event(handle, op='close', at_ns=time.monotonic_ns())
    finally:
        handle['trace'].close()
