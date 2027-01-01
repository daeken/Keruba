# SPDX-License-Identifier: MIT
"""The private disk may delay a reply only after finishing the selected operation."""

from copy import deepcopy
import json
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
H = runpy.run_path(str(HERE / 'mount_delay.py'))
M = H['M']


def fixture(mode, folder):
    plugin = runpy.run_path(str(H['PLUGIN']))
    disk = folder / 'root.img'
    with disk.open('xb') as image:
        image.truncate(2 << 30)
    plugin['config']('case', str(folder))
    plugin['config']('mode', mode)
    handle = plugin['open'](False)
    ns = 0
    waited = []

    def clock():
        nonlocal ns
        ns += 1
        return ns

    def wait(seconds):
        nonlocal ns
        ns += int(seconds * 1e9)
        with disk.open('rb') as image:
            waited.append((seconds, image.read(4096), synced.call_count))

    try:
        with patch('time.monotonic_ns', clock), patch('time.sleep', wait), patch('os.fsync') as synced:
            data = bytearray(4096)
            plugin['pread'](handle, data, 0, 0)
            plugin['pwrite'](handle, b'A' * 4096, 0, 0)
            if mode != 'write':
                plugin['flush'](handle, 0)
            if mode not in H['LATE']:
                plugin['pwrite'](handle, b'B' * 4096, 0, 0)
                plugin['flush'](handle, 0)
                plugin['pread'](handle, data, 0, 0)
                if data != b'B' * 4096:
                    raise ValueError('lost second write')
    finally:
        plugin['close'](handle)
    entries = [json.loads(line) for line in (folder / 'requests.jsonl').read_text().splitlines()]
    return waited, entries


class RequestTests(unittest.TestCase):
    def test_only_the_first_matching_operation_waits(self):
        for mode, seconds in [('control', 0), ('short', 4), ('write', 3), ('flush', 32)]:
            with self.subTest(mode=mode), TemporaryDirectory() as tmp:
                waits, entries = fixture(mode, Path(tmp))
                expected = [(seconds, b'A' * 4096, int(mode != 'write'))] if seconds else []
                self.assertEqual(waits, expected)
                sample = H['trace_result'](entries, mode)
                self.assertEqual(sample['delay_ms'], seconds * 1000)
                self.assertEqual(sample['op'], 'write' if mode == 'write' else 'flush')

    def test_check_the_operation_timing_and_final_counters(self):
        with TemporaryDirectory() as tmp:
            _, original = fixture('flush', Path(tmp))
        for index, key, value in [(0, 'offset', 4096), (0, 'size', 512), (1, 'writes', 2),
                                  (1, 'delay_ms', 4000), (1, 'reply_ns', original[1]['done_ns']),
                                  (1, 'start_ns', False), (2, 'writes', 2), (2, 'flushes', 0)]:
            with self.subTest(key=key, index=index), self.assertRaises(ValueError):
                changed = deepcopy(original)
                changed[index][key] = value
                H['trace_result'](changed, 'flush')
        for bad in [original[:2], original[1:], original[::-1]]:
            with self.assertRaises(ValueError):
                H['trace_result'](bad, 'flush')

    def test_changed_or_shared_disk_is_refused_before_writing(self):
        for link in ('hard', 'symbolic', 'wrong-size'):
            with self.subTest(link=link), TemporaryDirectory() as tmp:
                plugin = runpy.run_path(str(H['PLUGIN']))
                plugin['config']('case', tmp)
                plugin['config']('mode', 'flush')
                source, disk = Path(tmp) / 'original', Path(tmp) / 'root.img'
                with source.open('xb') as image:
                    image.truncate(2 << 30)
                if link == 'hard':
                    disk.hardlink_to(source)
                elif link == 'symbolic':
                    disk.symlink_to(source)
                else:
                    disk.write_bytes(b'small')
                with self.assertRaises((ValueError, OSError)):
                    plugin['open'](False)
                self.assertEqual(source.stat().st_size, 2 << 30)
                self.assertFalse((Path(tmp) / 'requests.jsonl').exists())

    def test_only_the_private_socket_replaces_the_file(self):
        for name, row in M['cases']().items():
            with self.subTest(name=name):
                command = row['argv']
                copy = H['diagnostic_command'](command)
                i = command.index('-blockdev') + 1
                self.assertEqual(command[:i] + command[i + 1:], copy[:i] + copy[i + 1:])
                node = json.loads(copy[i])
                self.assertEqual(node['file'], {'driver': 'nbd', 'server': {'type': 'unix', 'path': 'disk.sock'}})
                self.assertEqual(node['node-name'], 'rootfs')
                self.assertFalse(node['read-only'])

    def test_mount_refusal_is_neither_a_success_nor_a_host_timeout(self):
        cases = M['cases']()
        for name, row in cases.items():
            fixture = ('flush-x86_64-203fcd0/serial.bin' if name == 'x86_64-203fcd0'
                       else name + '.serial.bin')
            console = (M['RESULTS'] / fixture).read_bytes()
            self.assertTrue(H['timeout_result'](name, row, 'flush', console)['console_identical'])
            for mode, raw in [('control', console), ('short', console), ('flush', b''),
                              ('flush', console + b'Keruba power down\n'),
                              ('flush', console.replace(b'errno 110', b'errno 5'))]:
                with self.subTest(name=name, mode=mode), self.assertRaises(ValueError):
                    H['timeout_result'](name, row, mode, raw)
            if name == 'x86_64-203fcd0':
                with self.assertRaises(ValueError):
                    H['timeout_result'](name, row, 'write', console)
                with self.assertRaises(ValueError):
                    H['timeout_result'](name, row, 'flush', console.replace(b'30000009004', b'29999999999'))
