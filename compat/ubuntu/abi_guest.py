# SPDX-License-Identifier: MIT
"""Guest-only Ubuntu checks for behavior beyond the individual LTP commands."""
import fcntl
import mmap
import os
import time


def check_memory():
    with open('/proc/meminfo', encoding='ascii') as src:
        sizes = {key: int(value) for key, value, *unit in map(str.split, src) if unit == ['kB']}
    total = sizes['MemTotal:']
    assert total > 0
    assert total * 1024 == os.sysconf('SC_PHYS_PAGES') * os.sysconf('SC_PAGESIZE')
    assert 0 <= sizes['MemFree:'] <= total and 0 <= sizes['MemAvailable:'] <= total
    assert 0 <= sizes['SwapFree:'] <= sizes['SwapTotal:']


def check_vectors():
    fd = os.open('/run/keruba-vector', os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
    os.unlink('/run/keruba-vector')
    assert os.pwritev(fd, [b'abc', b'', b'def'], 0) == 6
    assert os.lseek(fd, 0, os.SEEK_CUR) == 0
    a, b = bytearray(2), bytearray(b'---')
    assert os.preadv(fd, [a, b], 2) == 4 and a + b == b'cdef-'
    assert os.preadv(fd, [a, b], -1) == 5 and a + b == b'abcde'
    assert os.pwritev(fd, [b'1', b'2'], -1) == 2
    assert os.pwritev(fd, [b'!', b'?'], 0, os.RWF_APPEND) == 2
    assert os.lseek(fd, 0, os.SEEK_CUR) == 7
    assert os.pread(fd, 16, 0) == b'abcde12!?'
    os.close(fd)


def check_packets():
    r, w = os.pipe2(os.O_DIRECT | os.O_NONBLOCK)
    assert fcntl.fcntl(w, fcntl.F_GETFL) & os.O_DIRECT
    assert os.writev(w, [b'abc', b'def']) == 6
    assert os.write(w, b'ghi') == 3
    assert os.read(r, 2) == b'ab'
    assert os.read(r, 10) == b'ghi'
    fcntl.fcntl(w, fcntl.F_SETFL, 0)
    assert os.write(w, b'x') == os.write(w, b'y') == 1
    os.close(w)
    assert os.read(r, 10) == b'xy' and os.read(r, 1) == b''
    os.close(r)


def check_fork():
    page = mmap.PAGESIZE
    with mmap.mmap(-1, page * 2, flags=mmap.MAP_SHARED) as shared, \
            mmap.mmap(-1, page, flags=mmap.MAP_PRIVATE) as private:
        shared[page - 2:page + 2] = b'live'
        private[:4] = b'here'
        pid = os.fork()
        if pid == 0:
            if shared[page - 2:page + 2] != b'live':
                os._exit(2)
            shared[page - 2:page + 2] = b'seen'
            private[:4] = b'away'
            shared.close()
            os._exit(0)
        assert os.waitpid(pid, 0) == (pid, 0)
        assert shared[page - 2:page + 2] == b'seen'
        assert private[:4] == b'here'
    with mmap.mmap(-1, page * 2, flags=mmap.MAP_SHARED) as fresh:
        assert fresh[:] == bytes(page * 2)


def check_clocks():
    # On Linux the two coarse and two alarm time bases are IDs 5, 6, 8 and 9.
    for clock in (time.CLOCK_PROCESS_CPUTIME_ID, time.CLOCK_THREAD_CPUTIME_ID, 5, 6, 8, 9):
        assert 0 < time.clock_getres(clock) <= 1
        first = time.clock_gettime_ns(clock)
        assert 0 <= first <= time.clock_gettime_ns(clock)
    start = time.process_time_ns()
    assert sum(range(10000)) == 49995000
    assert time.process_time_ns() > start


if __name__ == '__main__':
    for check in (check_memory, check_vectors, check_packets, check_fork, check_clocks):
        check()
        print('ABI-CHECK', check.__name__, 'ok', flush=True)
