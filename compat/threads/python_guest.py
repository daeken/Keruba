# SPDX-License-Identifier: MIT
"""Run under the Ubuntu Server console's installed Python."""
import os
import resource
import sys
import threading
import time


def progress(message):
    print('THREAD-CHECK', message, flush=True)


def thread_count():
    with open('/proc/self/status', encoding='ascii') as status:
        return int(next(line.split()[1] for line in status if line.startswith('Threads:')))


def wait_for_count(expected):
    # Python can publish join completion just before the native thread exits.
    until = time.monotonic() + 3
    while thread_count() != expected:
        assert time.monotonic() < until, (expected, thread_count())
        time.sleep(0.001)


def run(cpus):
    # Keep the original create / append / timed join observation first.
    values = []
    first = threading.Thread(target=values.append, args=(42,))
    first.start()
    first.join(3)
    assert not first.is_alive() and values == [42]
    progress('append=42 joined')

    pid = os.getpid()
    assert threading.get_native_id() == pid
    allowed = sorted(os.sched_getaffinity(0))
    assert len(allowed) == cpus
    local = threading.local()
    local.token = 'parent'
    seen = set()

    def worker(number, entered, resume, results):
        tid = threading.get_native_id()
        affinity = {allowed[number % cpus]}
        os.sched_setaffinity(0, affinity)
        assert os.getpid() == pid and tid != pid
        assert not hasattr(local, 'token')
        local.token = (number, tid)
        entered.wait(15)
        assert resume.wait(15)
        assert os.sched_getaffinity(0) == affinity
        assert local.token == (number, tid)
        results[number] = tid

    for _ in range(8):
        entered = threading.Barrier(5)
        resume = threading.Event()
        results = [None] * 4
        workers = [threading.Thread(target=worker, args=(n, entered, resume, results)) for n in range(4)]
        try:
            for thread in workers:
                thread.start()
            entered.wait(15)
            wait_for_count(5)
            assert os.sched_getaffinity(0) == set(allowed)
        finally:
            resume.set()
            for thread in workers:
                if thread.ident is not None:
                    thread.join(15)
                    assert not thread.is_alive()
        assert None not in results and len(set(results)) == 4
        assert local.token == 'parent'
        seen.update(results)
    assert len(seen) == 32
    progress(f'batches=8 workers=32 live=5 tls=ok affinity={cpus}')

    lock = threading.Lock()
    with lock:
        assert not lock.acquire(timeout=0.01)
    wait_for_count(1)
    assert threading.active_count() == 1
    progress('timeout=ok remaining=1')

    main = resource.getrusage(resource.RUSAGE_THREAD)
    process = resource.getrusage(resource.RUSAGE_SELF)
    # Compare total CPU time. Linux can apportion user and system time
    # differently in the separate process and thread accounting snapshots.
    assert min(main.ru_utime, main.ru_stime, process.ru_utime, process.ru_stime) >= 0
    assert process.ru_utime + process.ru_stime >= main.ru_utime + main.ru_stime
    progress('rusage=ok')


if __name__ == '__main__':
    run(int(sys.argv[1]))
