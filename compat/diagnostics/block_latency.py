# SPDX-License-Identifier: MIT
"""QEMU per-device latency counters for a single disposable Server boot."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import json
import socket
import time

# linux_smoke.boot launches QEMU with the private case directory as cwd.
SOCKET = 'latency.sock'
OPTIONS = ['-S', '-no-shutdown', '-qmp', 'unix:' + SOCKET]
# Intervals are lower-inclusive. Keep both guest deadlines visible.
BOUNDS = [1_000_000, 10_000_000, 100_000_000, 1_000_000_000, 2_000_000_000,
          5_000_000_000, 15_000_000_000, 30_000_000_000]
OPERATIONS = {'read': 'rd', 'write': 'wr', 'flush': 'flush'}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def original(argv):
    require(argv[-len(OPTIONS):] == OPTIONS, 'changed block measurement options')
    return argv[:-len(OPTIONS)]


def receive(stream):
    message = json.loads(stream.readline(1 << 20))
    require(isinstance(message, dict), 'unexpected QMP message')
    return message


class Monitor:
    """Use a private local socket. Only the test VM connects to this listener."""

    def __init__(self, stream):
        self.stream = stream
        self.events = []
        self.version = receive(stream)['QMP']['version']['qemu']

    def call(self, operation, **arguments):
        request = dict(execute=operation, arguments=arguments, id=operation)
        self.stream.write(json.dumps(request).encode() + b'\n')
        self.stream.flush()
        while True:
            message = receive(self.stream)
            if 'event' in message:
                self.events.append(message)
                continue
            require(message.get('id') == operation and 'return' in message, f'QMP failed: {message}')
            return message['return']

    def disk(self):
        devices = [item for item in self.call('query-blockstats') if item.get('node-name') == 'rootfs']
        require(len(devices) == 1, 'expected a single rootfs device')
        return {key: devices[0][key] for key in ('node-name', 'qdev', 'stats')}

    def first_flush(self, start, origin):
        # The previous snapshot may still show zero completions during
        # a long flush. Keep its counters and the first nonzero batch.
        before = dict(at_ns=0, disk=start)
        while not any(e['event'] == 'STOP' for e in self.events):
            time.sleep(0.025)
            device = self.disk()
            current = dict(at_ns=time.monotonic_ns() - origin, disk=device)
            if device['stats']['flush_operations']:
                return dict(before=before, after=current)
            before = current
        raise ValueError('guest stopped before a flush was observed')

    def collect(self, first_flush=False):
        self.call('qmp_capabilities')
        device = self.disk()['qdev']
        self.call('block-latency-histogram-set', id=device, boundaries=BOUNDS)
        start = self.disk()
        origin = time.monotonic_ns()
        self.call('cont')
        samples = {'first_flush': self.first_flush(start, origin)} if first_flush else {}
        while not any(e['event'] == 'STOP' for e in self.events):
            event = receive(self.stream)
            require('event' in event, 'unexpected message during boot')
            self.events.append(event)
        status = self.call('query-status')
        final = self.disk()
        return dict(schema='keruba-block-latency/1', version=self.version, start=start, final=final,
                    status=status, events=self.events.copy(), **samples)


def collect(listener, case, timeout, first_flush):
    listener.settimeout(min(timeout, 15))
    connection, _ = listener.accept()
    with connection:
        connection.settimeout(timeout)
        with connection.makefile('rwb') as stream:
            try:
                monitor = Monitor(stream)
                data = monitor.collect(first_flush)
                data['launch_sha256'] = hashlib.sha256((case / 'launch.json').read_bytes()).hexdigest()
                # -no-shutdown leaves QEMU alive after the guest has stopped.
                # Sending bytes is not confirmation that QEMU handled quit.
                # Keep the connection open until the matching reply arrives.
                connection.settimeout(min(15, timeout))
                require(monitor.call('quit') == {}, 'unexpected QMP quit response')
                data['quit_acknowledged'] = True
            except Exception:
                # A broken protocol still invalidates the run. Request cleanup
                # on a best-effort basis so a running VM can exit promptly.
                try:
                    connection.sendall(b'{"execute":"quit"}\n')
                except OSError:
                    pass
                raise
            with (case / 'latency.json').open('x') as output:
                json.dump(data, output, sort_keys=True, indent=2)
                output.write('\n')


@contextmanager
def recording(case, timeout, *, first_flush=False):
    """Call the serial driver with these extra options, then join the observer."""
    path = case / SOCKET
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
        listener.bind(str(path))
        try:
            listener.listen(1)
            with ThreadPoolExecutor(max_workers=1) as pool:
                result = pool.submit(collect, listener, case, timeout, first_flush)
                yield OPTIONS
                result.result()
        finally:
            path.unlink(missing_ok=True)


def check_total(bins, elapsed):
    # The last bin is unbounded. All other upper limits are exclusive.
    floor = sum(n * low for n, low in zip(bins, [0, *BOUNDS], strict=True))
    ceiling = sum(n * (high - 1) for n, high in zip(bins[:-1], BOUNDS, strict=True))
    require(floor <= elapsed and (bins[-1] or elapsed <= ceiling), 'latency total outside the bins')


def metrics(stats, op):
    def count(value):
        require(type(value) is int and value >= 0, 'invalid QEMU block counter')
        return value

    hist = stats[op + '_latency_histogram']
    require([count(n) for n in hist['boundaries']] == BOUNDS and len(hist['bins']) == len(BOUNDS) + 1,
            'unexpected latency intervals')
    bins = [count(n) for n in hist['bins']]
    operations = count(stats[op + '_operations'])
    require(count(stats['failed_' + op + '_operations']) == 0
            and count(stats['invalid_' + op + '_operations']) == 0, 'failed or invalid block request')
    require(sum(bins) == operations, 'latency samples differ from the device operation count')
    elapsed = count(stats[op + '_total_time_ns'])
    check_total(bins, elapsed)
    return dict(operations=operations, total_ns=elapsed, bins=bins)


def first_batch(samples, device, final):
    """Do not divide a batch total by its size and call it the first duration."""
    before, after = samples['before'], samples['after']
    times = before['at_ns'], after['at_ns']
    require(all(type(t) is int for t in times) and 0 <= times[0] < times[1],
            'bad first flush sample times')
    previous = {name: dict(operations=0, total_ns=0, bins=[0] * (len(BOUNDS) + 1))
                for name in OPERATIONS}
    for snapshot in (before, after):
        current = snapshot['disk']
        require(current['node-name'] == 'rootfs' and current['qdev'] == device,
                'first flush sampled another device')
        stats = current['stats']
        require(stats['account_failed'] is True and stats['account_invalid'] is True,
                'incomplete first flush error accounting')
        for name, op in OPERATIONS.items():
            item = metrics(stats, op)
            elapsed = item['total_ns'] - previous[name]['total_ns']
            amounts = [n - p for n, p in zip(item['bins'], previous[name]['bins'], strict=True)]
            require(all(x >= 0 for x in amounts), 'non-monotone first flush bins')
            check_total(amounts, elapsed)
            tail = [n - p for n, p in zip(final[name]['bins'], item['bins'], strict=True)]
            require(all(x >= 0 for x in tail), 'first flush sample exceeds final counts')
            check_total(tail, final[name]['total_ns'] - item['total_ns'])
            previous[name] = item
        require(bool(previous['flush']['operations']) == (snapshot is after),
                'missing transition from zero completed flushes')
    return dict(before_ns=times[0], after_ns=times[1], **previous)


def review(data, launch_sha256, *, first_flush=False):
    require(data['schema'] == 'keruba-block-latency/1', 'unknown latency record')
    require(data['launch_sha256'] == launch_sha256, 'different latency launch')
    # Earlier observers recorded counters before requesting monitor shutdown.
    if 'quit_acknowledged' in data:
        require(data['quit_acknowledged'] is True, 'unconfirmed monitor shutdown')
    status = data['status']
    require(status['running'] is False and status['status'] == 'shutdown', 'guest did not stop')
    events = [row for row in data['events'] if row['event'] in ('RESUME', 'SHUTDOWN', 'STOP')]
    require([row['event'] for row in events] == ['RESUME', 'SHUTDOWN', 'STOP']
            and events[1]['data'] == {'guest': True, 'reason': 'guest-shutdown'},
            'missing guest shutdown or extra stop')
    start, end = data['start'], data['final']
    require(start['node-name'] == end['node-name'] == 'rootfs'
            and isinstance(start['qdev'], str) and start['qdev']
            and start['qdev'] == end['qdev'], 'wrong root device')
    results = {}
    for record in (start, end):
        require(record['stats']['account_failed'] is True and record['stats']['account_invalid'] is True,
                'incomplete error accounting')
    for name, op in OPERATIONS.items():
        require(metrics(start['stats'], op)['operations'] == 0, 'device already in use at launch')
        results[name] = metrics(end['stats'], op)
        require(results[name]['operations'] > 0, 'missing ' + name + ' samples')
    require(('first_flush' in data) == first_flush, 'missing or unexpected first flush samples')
    if first_flush:
        results['first_flush'] = first_batch(data['first_flush'], start['qdev'], results)
    return dict(boundaries_ns=BOUNDS, **results)
