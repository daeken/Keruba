# SPDX-License-Identifier: MIT
"""Check the measurement independently from any QEMU host."""

import copy
import json
from pathlib import Path
import runpy
import select
import socket
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

B = runpy.run_path(str(Path(__file__).with_name('block_latency.py')))
BOUNDS = B['BOUNDS']
LAUNCH = 'f' * 64


def disk(full):
    stats = dict(account_failed=True, account_invalid=True)
    for field in ['rd', 'wr', 'flush']:
        stats[field + '_latency_histogram'] = {
            'boundaries': list(BOUNDS), 'bins': [int(full)] + [0] * len(BOUNDS),
        }
        stats[field + '_operations'] = int(full)
        stats[field + '_total_time_ns'] = int(full) * (BOUNDS[0] - 1)
        stats['failed_' + field + '_operations'] = 0
        stats['invalid_' + field + '_operations'] = 0
    return {'node-name': 'rootfs', 'qdev': '/machine/root', 'stats': stats}


def events():
    return [{'event': 'RESUME'}, {'event': 'SHUTDOWN', 'data': {'guest': True, 'reason': 'guest-shutdown'}},
            {'event': 'STOP'}]


def sample():
    return dict(schema='keruba-block-latency/1', launch_sha256=LAUNCH,
                status=dict(running=False, status='shutdown'), events=events(),
                start=disk(False), final=disk(True))


class BlockLatency(unittest.TestCase):
    def test_reject_different_launch_or_another_device(self):
        self.assertEqual(B['original'](['qemu', *B['OPTIONS']]), ['qemu'])
        with self.assertRaises(ValueError):
            B['original'](['qemu', '-S'])
        for keys, value in [
            (('launch_sha256',), 'e' * 64), (('status', 'running'), True),
            (('final', 'node-name'), 'other'), (('final', 'qdev'), '/machine/other'),
            (('quit_acknowledged',), False), (('quit_acknowledged',), 1),
            (('events',), events()[:-1]), (('events', 1, 'data', 'guest'), False),
            (('start',), disk(True)), (('final',), disk(False)),
            (('final', 'stats', 'account_failed'), False),
            (('final', 'stats', 'invalid_rd_operations'), 1),
            (('final', 'stats', 'failed_wr_operations'), 1),
        ]:
            with self.subTest(keys=keys), self.assertRaises(ValueError):
                data = sample()
                item = data
                for key in keys[:-1]:
                    item = item[key]
                item[keys[-1]] = value
                B['review'](data, LAUNCH)

    def test_intervals_and_counts(self):
        original = sample()
        for index, low in enumerate([0, *BOUNDS]):
            data = copy.deepcopy(original)
            stats = data['final']['stats']
            hist = stats['flush_latency_histogram']
            hist['bins'] = [int(i == index) for i in range(len(BOUNDS) + 1)]
            stats['flush_total_time_ns'] = low
            result = B['review'](data, LAUNCH)['flush']
            self.assertEqual(result['bins'], hist['bins'])
            if index:
                stats['flush_total_time_ns'] = low - 1
                with self.assertRaisesRegex(ValueError, 'outside'):
                    B['review'](data, LAUNCH)
            if index < len(BOUNDS):
                stats['flush_total_time_ns'] = BOUNDS[index]
                with self.assertRaisesRegex(ValueError, 'outside'):
                    B['review'](data, LAUNCH)
        for key, value in [('boundaries', BOUNDS[:-1]), ('bins', []),
                           ('bins', [True] * 9), ('bins', [0] * 9), ('bins', [-1, 2] + [0] * 7)]:
            data = sample()
            data['final']['stats']['rd_latency_histogram'][key] = value
            with self.assertRaises(ValueError):
                B['review'](data, LAUNCH)

    def test_collect_first_flush_from_running_totals(self):
        control = sample()
        full, empty = control['final'], control['start']
        device = full['qdev']
        # If two flushes finish between polls, report their combined time.
        batch = copy.deepcopy(full)
        stats = batch['stats']
        stats['flush_latency_histogram']['bins'][0] += 1
        stats['flush_operations'] = 2
        stats['flush_total_time_ns'] = 1250000
        calls = iter([empty, batch])
        observe = B['Monitor'].first_flush
        proxy = type('Fixture', (), dict(events=[], disk=lambda _: next(calls)))()
        times = iter([200, 500])
        with patch.object(B['time'], 'sleep'), patch.object(B['time'], 'monotonic_ns', lambda: next(times)):
            samples = observe(proxy, empty, 100)
        data = dict(control, first_flush=samples, final=batch)
        result = B['review'](data, LAUNCH, first_flush=True)['first_flush']
        self.assertEqual((result['before_ns'], result['after_ns']), (100, 400))
        self.assertEqual(result['flush']['operations'], 2)
        self.assertEqual(result['flush']['total_ns'], 1250000)
        self.assertEqual(result['flush']['bins'][0], 2)
        self.assertEqual(device, samples['after']['disk']['qdev'])
        with self.assertRaisesRegex(ValueError, 'unexpected first flush'):
            B['review'](data, LAUNCH)
        with self.assertRaisesRegex(ValueError, 'missing or unexpected'):
            B['review'](control, LAUNCH, first_flush=True)

    def test_first_flush_matches_device_and_remaining_histogram(self):
        control = sample()
        data = dict(control, first_flush={
            'before': dict(at_ns=5, disk=disk(False)), 'after': dict(at_ns=8, disk=disk(True)),
        })
        B['review'](data, LAUNCH, first_flush=True)
        for keys, value in [
            (('before', 'at_ns'), True), (('after', 'at_ns'), 5),
            (('before', 'disk'), disk(True)), (('after', 'disk'), disk(False)),
            (('after', 'disk', 'qdev'), '/other'), (('after', 'disk', 'stats', 'account_invalid'), False),
            (('after', 'disk', 'stats', 'flush_total_time_ns'), 712345),
        ]:
            value_copy = copy.deepcopy(data)
            current = value_copy['first_flush']
            for key in keys[:-1]:
                current = current[key]
            current[keys[-1]] = value
            with self.subTest(keys=keys), self.assertRaises(ValueError):
                B['review'](value_copy, LAUNCH, first_flush=True)
        # One intermediate read cannot subsequently disappear.
        data['final']['stats']['rd_latency_histogram']['bins'][:2] = [0, 1]
        data['final']['stats']['rd_total_time_ns'] = 2_000_000
        with self.assertRaisesRegex(ValueError, 'exceeds final'):
            B['review'](data, LAUNCH, first_flush=True)

    def test_private_monitor_negotiates_latency_before_resume(self):
        case = self.exchange({'id': 'quit', 'return': {}})
        report = json.loads((case / 'latency.json').read_bytes())
        self.assertIs(report['quit_acknowledged'], True)
        self.assertEqual(report['events'], events())
        self.assertEqual(B['review'](report, report['launch_sha256'])['read']['operations'], 1)

    def test_missing_mismatched_or_invalid_quit_reply_cannot_publish_a_sample(self):
        for reply in (None, {'id': 'other', 'return': {}}, {'id': 'quit', 'return': 1},
                      {'id': 'quit', 'error': {'class': 'GenericError'}}):
            with self.subTest(reply=reply), self.assertRaises(ValueError):
                self.exchange(reply)

    def exchange(self, reply):
        # Reply to the real local listener without starting a guest.
        case = Path(self.enterContext(TemporaryDirectory()))
        (case / 'launch.json').write_bytes(b'{}')
        try:
            address = case / B['SOCKET']
            with B['recording'](case, 3) as options:
                self.assertEqual(options, ['-S', '-no-shutdown', '-qmp', 'unix:latency.sock'])
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                    client.settimeout(3)
                    client.connect(str(address))
                    with client.makefile('rwb') as io:
                        def send(data):
                            io.write(json.dumps(data).encode() + b'\n')
                            io.flush()

                        send({'QMP': {'version': {'qemu': {}}}})
                        for call, response in [('qmp_capabilities', {}), ('query-blockstats', [disk(False)]),
                                               ('block-latency-histogram-set', {}), ('query-blockstats', [disk(False)]),
                                               ('cont', {}), ('query-status', sample()['status']),
                                               ('query-blockstats', [disk(True)])]:
                            request = json.loads(io.readline())
                            self.assertEqual(request['execute'], call)
                            if call == 'block-latency-histogram-set':
                                self.assertEqual(request['arguments'], {'id': '/machine/root', 'boundaries': BOUNDS})
                            if call == 'cont':
                                send(events()[0])
                            send({'id': request['id'], 'return': response})
                            if call == 'cont':
                                for event in events()[1:]:
                                    send(event)
                        request = json.loads(io.readline())
                        self.assertEqual(request, {'execute': 'quit', 'arguments': {}, 'id': 'quit'})
                        # A slow monitor still has an open connection: no EOF,
                        # extra command or accepted report before the reply.
                        self.assertEqual(select.select([client], [], [], .04)[0], [])
                        self.assertFalse((case / 'latency.json').exists())
                        send({'event': 'SHUTDOWN', 'data': {'guest': False, 'reason': 'host-qmp-quit'}})
                        if reply is not None:
                            send(reply)
        finally:
            self.assertFalse(address.exists())
            if reply != {'id': 'quit', 'return': {}}:
                self.assertFalse((case / 'latency.json').exists())
        return case
