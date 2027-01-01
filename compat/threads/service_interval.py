# SPDX-License-Identifier: MIT
"""Measure root disk activity between two console prompts without changing the guest."""

import hashlib
from pathlib import Path
import runpy
import socket
import time


HERE = Path(__file__).resolve().parent
BLOCK = runpy.run_path(str(HERE.parent / 'diagnostics/block_latency.py'))
require = BLOCK['require']
SOCKET = 'service.sock'
OPTIONS = ['-qmp', 'unix:' + SOCKET + ',server=on,wait=off']
COMMANDS = (b'systemctl start keruba-steady.service;', b'journalctl --sync &&')
EXPECT = (b'KERUBA-STEADY reload=0', b'KERUBA-STEADY start=0')


def digest(data):
    return hashlib.sha256(data).hexdigest()


def edge(phase, send, reply):
    for i, prefix in enumerate(COMMANDS):
        if send.startswith(prefix):
            require(reply.splitlines().count(EXPECT[i]) == 1, 'missing service boundary')
            return dict(phase=phase, input_sha256=digest(send), reply_sha256=digest(reply))
    return None


def boundaries(requests, raw):
    """Reproduce the serial driver's prompt matches, including the preceding response."""
    cursor = 0
    steps = []
    for phase, (marker, send) in enumerate(requests):
        found = raw.find(marker, cursor)
        require(found >= 0, 'absent serial prompt')
        end = found + len(marker)
        item = edge(phase, send, raw[cursor:end])
        if item:
            steps.append(item)
        cursor = end
    require(len(steps) == 2 and steps[1]['phase'] == steps[0]['phase'] + 1,
            'missing or separated service commands')
    require(all(requests[s['phase']][1].startswith(prefix) for s, prefix in zip(steps, COMMANDS, strict=True)),
            'wrong service command order')
    return steps


class Recorder:
    """Use a second, private monitor so the event observer stays in charge of shutdown."""

    def __init__(self, case):
        self.path = case / SOCKET
        self.readings = []

    def before_send(self, phase, send, reply):
        boundary = edge(phase, send, reply)
        if boundary is None:
            return
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
            connection.settimeout(10)
            connection.connect(str(self.path))
            with connection.makefile('rwb') as stream:
                qmp = BLOCK['Monitor'](stream)
                qmp.call('qmp_capabilities')
                start = time.monotonic_ns()
                disk = qmp.disk()
                end = time.monotonic_ns()
        self.readings.append(dict(boundary=boundary, start_ns=start, end_ns=end,
                                  disk=disk, version=qmp.version))


def difference(before, after):
    bins = [n - p for n, p in zip(after['bins'], before['bins'], strict=True)]
    elapsed = after['total_ns'] - before['total_ns']
    require(all(n >= 0 for n in bins), 'non-monotone service bins')
    BLOCK['check_total'](bins, elapsed)
    return dict(bins=bins, operations=sum(bins), total_ns=elapsed)


def transferred(record, boot):
    """Reconstruct guest-visible byte counts from the same four device samples."""
    require(record['launch_sha256'] == boot['launch_sha256'] and len(record['readings']) == 2,
            'expected the service readings for this boot')
    disks = [boot['start'], *(row['disk'] for row in record['readings']), boot['final']]
    result = {}
    for key, label in (('rd', 'read'), ('wr', 'write')):
        counts = [d['stats'][key + '_bytes'] for d in disks]
        require(all(type(n) is int and n >= 0 and n % 512 == 0 for n in counts)
                and counts[0] == 0 and counts == sorted(counts), 'bad disk transfer counters')
        result[label] = counts[2] - counts[1]
    return result


def review(record, boot, whole, requests, raw):
    """The outer reviewer has already validated the complete boot histogram."""
    require(record['launch_sha256'] == boot['launch_sha256'], 'different service launch')
    readings = record['readings']
    require(len(readings) == 2, 'expected two service samples')
    points = boundaries(requests, raw)
    stats = []
    last = -1
    for row, expected in zip(readings, points, strict=True):
        require(row['boundary'] == expected and type(row['boundary']['phase']) is int,
                'sample taken at another prompt')
        a, b = row['start_ns'], row['end_ns']
        require(type(a) is int and type(b) is int and last < a <= b, 'bad sample time')
        last = b
        target = row['disk']
        require(target['node-name'] == 'rootfs' and target['qdev'] == boot['start']['qdev']
                and row['version'] == boot['version'], 'different service device')
        values = target['stats']
        require(values['account_invalid'] is True and values['account_failed'] is True,
                'missing device error accounting')
        stats.append({name: BLOCK['metrics'](values, key) for name, key in BLOCK['OPERATIONS'].items()})
    result = {}
    for name in BLOCK['OPERATIONS']:
        result[name] = difference(stats[0][name], stats[1][name])
        difference(stats[1][name], whole[name])
    require(result['write']['operations'] > 0 and result['flush']['operations'] > 0,
            'no service writes or flushes')
    return result
