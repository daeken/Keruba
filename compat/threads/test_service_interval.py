# SPDX-License-Identifier: MIT
"""Exercise serial marker selection and independent service disk samples."""

import copy
import gzip
import json
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest.mock import patch


HERE = Path(__file__).resolve().parent
S = runpy.run_path(str(HERE / 'steady.py'))
B = S['INTERVAL']
BLOCK = S['LATENCY']
FIX = runpy.run_path(str(HERE.parent / 'diagnostics/test_block_latency.py'))
CHECK = S['WORK']['CHECK']


def readings():
    requests = S['drive'](False)[-4:-2]
    raw = b'KERUBA-STEADY reload=0\r\nubuntu# KERUBA-STEADY start=0\r\nubuntu# '
    points = B['boundaries'](requests, raw)
    boot = FIX['sample']()
    boot['version'] = {'major': 9, 'minor': 2, 'micro': 1}
    whole = BLOCK['review'](boot, FIX['LAUNCH'])
    rows = [dict(boundary=p, start_ns=i * 10, end_ns=i * 10 + 1, disk=FIX['disk'](i == 1),
                 version=boot['version']) for i, p in enumerate(points)]
    return dict(readings=rows, launch_sha256=FIX['LAUNCH']), boot, whole, requests, raw


class IntervalTests(unittest.TestCase):
    def test_match_real_linux_and_keruba_dialogue(self):
        archive = HERE.parent / 'results/thread-steady-20270101/raid-timed-x4.json.gz'
        logs = json.loads(gzip.decompress(archive.read_bytes()))['logs']
        std = CHECK['drive'](True, platform=S['WORK']['AMD']['NATIVE'])
        requests = std[:-2] + S['WORK']['timer_request'](['-append', '']) + S['drive'](False) + std[-2:]
        for label in ('linux', 'keruba'):
            raw = logs[label]['serial'].encode()
            points = B['boundaries'](requests, raw)
            self.assertEqual([requests[p['phase']] for p in points], S['drive'](False)[-4:-2])
            for key in (b'KERUBA-STEADY reload=0', b'KERUBA-STEADY start=0'):
                with self.assertRaises(ValueError):
                    B['boundaries'](requests, raw.replace(key, b'failed'))

    def test_hook_receives_completed_prompt_before_writing(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            # This child cannot exit until the serial driver has sent both lines.
            program = "print('first', flush=True); print(input() + ' next', flush=True); print(input())"
            steps = [(b'first\n', b'abc\n'), (b'next\n', b'def\n')]
            seen = []
            command = [sys.executable, '-B', '-u', '-c', program]
            CHECK['launch_case'](path, command, 8, steps, 'private', sync=False,
                                 before_send=lambda *args: seen.append(args))
            self.assertEqual(seen, [(0, b'abc\n', b'first\n'), (1, b'def\n', b'abc next\n')])
            self.assertEqual((path / 'stdin.bin').read_bytes(), b'abc\ndef\n')
            self.assertEqual((path / 'serial.bin').read_bytes(), b'first\nabc next\ndef\n')

    def test_only_writers_get_a_second_monitor(self):
        monitor = S['Timings'](True)
        for folder in ('keruba', 'linux', 'linux-to-keruba', 'keruba-to-linux'):
            cmd = monitor.replay(Path(folder), ['qemu'])
            self.assertEqual(cmd.count('-qmp'), 2 if '-' not in folder else 1)
            self.assertEqual(S['Timings']().replay(Path(folder), ['qemu']), ['qemu'] + BLOCK['OPTIONS'])

    def test_check_every_counter_and_boundary_against_its_boot(self):
        record, *rest = readings()
        result = B['review'](record, *rest)
        self.assertEqual(result['flush'], rest[1]['flush'])
        for keys, value in [
            (('launch_sha256',), 'c' * 64),
            (('readings',), []),
            (('readings', 0, 'start_ns'), True),
            (('readings', 1, 'start_ns'), 1),
            (('readings', 0, 'boundary', 'phase'), 1),
            (('readings', 1, 'boundary', 'reply_sha256'), 'b' * 64),
            (('readings', 0, 'version'), {}),
            (('readings', 1, 'disk', 'qdev'), 'another device'),
            (('readings', 1, 'disk', 'stats', 'invalid_rd_operations'), 1),
            (('readings', 1, 'disk', 'stats', 'account_failed'), False),
            (('readings', 1, 'disk', 'stats', 'failed_flush_operations'), 1),
            (('readings', 0, 'disk'), FIX['disk'](True)),
            (('readings', 1, 'disk', 'stats', 'flush_total_time_ns'), 0),
        ]:
            with self.subTest(keys=keys), self.assertRaises(ValueError):
                changed = copy.deepcopy(record)
                target = changed
                for key in keys[:-1]:
                    target = target[key]
                target[keys[-1]] = value
                B['review'](changed, *rest)

    def test_saved_measurements_use_the_writer_and_report_the_same_counts(self):
        record = runpy.run_path(str(HERE / 'steady_record.py'))
        root = record['ROOT']
        ref = json.loads((root.parent / 'thread-compression-20270101/references.json').read_bytes())
        paths = sorted(root.glob('raid-window-*.json.gz'))
        self.assertTrue(paths)
        for path in paths:
            data = json.loads(gzip.decompress(path.read_bytes()))
            arch, cpus = data['report']['arch'], data['report']['cpus']
            args = arch, cpus, True, ref[arch]
            reviewed = record['replay'](data, *args, interval=True)
            for boot in data['report']['boots'][:2]:
                stats = reviewed['writers'][boot['system']]
                self.assertEqual(stats['interval'], boot['interval'])
                self.assertGreater(stats['interval']['flush']['operations'], 0)
                self.assertGreater(stats['bytes']['write'], 0)
                self.assertGreaterEqual(stats['bytes']['read'], 0)
            for change in ('reader', 'mode', 'another-boot', 'totals', 'absent'):
                with self.subTest(name=path.name, change=change), self.assertRaises(ValueError):
                    changed = copy.deepcopy(data)
                    logs = changed['logs']
                    if change == 'reader':
                        logs['keruba-to-linux']['interval'] = logs['linux']['interval']
                    elif change == 'mode':
                        del changed['report']['service_interval']
                    elif change == 'another-boot':
                        logs['keruba']['interval'] = logs['linux']['interval']
                    elif change == 'totals':
                        changed['report']['boots'][1]['interval']['flush']['operations'] += 1
                    else:
                        del logs['linux']['interval']
                    record['replay'](changed, *args, interval=True)

    def test_guest_byte_counts_must_fit_the_whole_boot(self):
        record, boot, *_ = readings()
        samples = [boot['start'], *(p['disk'] for p in record['readings']), boot['final']]
        for n, sample in enumerate(samples):
            sample['stats'].update(rd_bytes=512 * n, wr_bytes=4096 * n)
        self.assertEqual(B['transferred'](record, boot), {'read': 512, 'write': 4096})
        for index, field, value in [(0, 'rd', 512), (1, 'wr', -512), (1, 'rd', 513),
                                    (2, 'rd', 0), (2, 'wr', 16384), (3, 'rd', False)]:
            with self.subTest(index=index, field=field), self.assertRaises(ValueError):
                with patch.dict(samples[index]['stats'], {field + '_bytes': value}):
                    B['transferred'](record, boot)

    def test_nonmonotone_histogram_bins_and_inconsistent_time(self):
        record, boot, whole, *rest = readings()
        for names, size in ((('wr', 'write'), 2), (('rd', 'read'), 1)):
            with self.subTest(names=names), self.assertRaises(ValueError):
                data = copy.deepcopy(record)
                stats = data['readings'][1]['disk']['stats']
                op = names[0]
                stats[op + '_latency_histogram']['bins'][0] = size
                stats[op + '_operations'] = size
                stats[op + '_total_time_ns'] = 0
                B['review'](data, boot, whole, *rest)
