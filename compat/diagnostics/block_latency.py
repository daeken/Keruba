# SPDX-License-Identifier: MIT
"""QEMU per-device latency counters for a single disposable Server boot."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import json
import socket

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

    def collect(self):
        self.call('qmp_capabilities')
        device = self.disk()['qdev']
        self.call('block-latency-histogram-set', id=device, boundaries=BOUNDS)
        start = self.disk()
        self.call('cont')
        while not any(e['event'] == 'STOP' for e in self.events):
            event = receive(self.stream)
            require('event' in event, 'unexpected message during boot')
            self.events.append(event)
        status = self.call('query-status')
        final = self.disk()
        return dict(schema='keruba-block-latency/1', version=self.version, start=start, final=final,
                    status=status, events=self.events)


def collect(listener, case, timeout):
    listener.settimeout(min(timeout, 15))
    connection, _ = listener.accept()
    with connection:
        connection.settimeout(timeout)
        with connection.makefile('rwb') as stream:
            try:
                data = Monitor(stream).collect()
                data['launch_sha256'] = hashlib.sha256((case / 'launch.json').read_bytes()).hexdigest()
                with (case / 'latency.json').open('x') as output:
                    json.dump(data, output, sort_keys=True, indent=2)
                    output.write('\n')
            finally:
                # On success the guest is stopped. On a protocol error stop
                # this disposable run so the serial driver needn't time out.
                try:
                    connection.sendall(b'{"execute":"quit"}\n')
                except OSError:
                    pass


@contextmanager
def recording(case, timeout):
    """Call the serial driver with these extra options, then join the observer."""
    path = case / SOCKET
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
        listener.bind(str(path))
        try:
            listener.listen(1)
            with ThreadPoolExecutor(max_workers=1) as pool:
                result = pool.submit(collect, listener, case, timeout)
                yield OPTIONS
                result.result()
        finally:
            path.unlink(missing_ok=True)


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
    # The last bin is unbounded. All other upper limits are exclusive.
    floor = sum(n * low for n, low in zip(bins, [0, *BOUNDS], strict=True))
    ceiling = sum(n * (high - 1) for n, high in zip(bins[:-1], BOUNDS, strict=True))
    require(floor <= elapsed and (bins[-1] or elapsed <= ceiling), 'latency total outside the bins')
    return dict(operations=operations, total_ns=elapsed, bins=bins)


def review(data, launch_sha256):
    require(data['schema'] == 'keruba-block-latency/1', 'unknown latency record')
    require(data['launch_sha256'] == launch_sha256, 'different latency launch')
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
    return dict(boundaries_ns=BOUNDS, **results)
