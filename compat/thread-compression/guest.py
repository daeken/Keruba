# SPDX-License-Identifier: MIT
"""Check two concurrent stdlib zlib calls on pinned native threads."""
import os
import random
import sys
import threading
import time
import zlib

SIZE = 1536 * 1024


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def run(cpus):
    pid = os.getpid()
    parent_affinity = os.sched_getaffinity(0)
    cpus_for_workers = (0, cpus - 1)
    require(set(cpus_for_workers) <= parent_affinity, f'missing CPUs in {parent_affinity}')
    alphabet = bytes(range(32)) * 8
    inputs = tuple(random.Random(3108 + i).randbytes(SIZE).translate(alphabet) for i in range(2))
    gate = threading.Barrier(2, timeout=15)
    local = threading.local()
    local.token = 'parent'
    results = [None, None]
    errors = [None, None]

    def worker(i, cpu, plain):
        try:
            tid = threading.get_native_id()
            affinity = {cpu}
            os.sched_setaffinity(0, affinity)
            require(os.sched_getaffinity(0) == affinity, f'{tid} affinity setup failed')
            require(os.getpid() == pid and tid != pid, f'unexpected worker ID {tid}')
            require(not hasattr(local, 'token'), f'{tid} inherited TLS')
            token = local.token = (i, tid)
            gate.wait()
            start = time.monotonic_ns()
            compressed = zlib.compress(plain, level=6)
            end = time.monotonic_ns()
            require(os.sched_getaffinity(0) == affinity, f'{tid} affinity changed')
            require(local.token == token, f'{tid} TLS changed')
            results[i] = tid, cpu, start, end, compressed
        except BaseException as error:
            errors[i] = error
            gate.abort()

    pairs = zip(cpus_for_workers, inputs, strict=True)
    threads = [threading.Thread(target=worker, args=(i, cpu, plain), daemon=True)
               for i, (cpu, plain) in enumerate(pairs)]
    started = []
    try:
        for thread in threads:
            thread.start()
            started.append(thread)
    except BaseException:
        gate.abort()
        raise
    finally:
        deadline = time.monotonic() + 45
        for thread in started:
            thread.join(max(0, deadline - time.monotonic()))

    failures = [error for error in errors if error is not None]
    failures.extend(TimeoutError(f'{thread.name} did not finish') for thread in threads if thread.is_alive())
    if failures:
        raise BaseExceptionGroup('zlib workers failed', failures)
    require(os.sched_getaffinity(0) == parent_affinity, 'parent affinity changed')
    require(local.token == 'parent', 'parent TLS changed')
    require(results[0][0] != results[1][0], 'worker IDs match')
    fields = [f'cpus={cpus}', f'pid={pid}', f'input_bytes={SIZE}']
    for i, (plain, (tid, cpu, start, end, compressed)) in enumerate(zip(inputs, results, strict=True)):
        require(start < end, f'{tid} invalid timestamps')
        require(zlib.decompress(compressed) == plain, f'{tid} byte comparison failed')
        fields.extend((f'tid{i}={tid}', f'cpu{i}={cpu}', f'start{i}_ns={start}',
                       f'end{i}_ns={end}', f'zbytes{i}={len(compressed)}'))
    print('K-ZLIB', *fields, 'tls=ok', 'verified=2', flush=True)


if __name__ == '__main__':
    if len(sys.argv) != 2 or sys.argv[1] not in ('1', '4'):
        raise SystemExit('usage: guest.py {1,4}')
    run(int(sys.argv[1]))
