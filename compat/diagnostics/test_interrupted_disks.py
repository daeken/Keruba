# SPDX-License-Identifier: MIT
"""Check the external volume observations without requiring the retained disks."""

from collections import Counter
from datetime import datetime
import gzip
import hashlib
import json
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1] / 'results/thread-mount-rejected-20270101'
INDEX = '050af15efb3766ffc2bc08f33e457b2491c726fe5800020f89e79026ec54a5f4'


class InterruptedDisks(unittest.TestCase):
    def setUp(self):
        data = (ROOT / 'interrupted-disks.json').read_bytes()
        self.assertEqual(hashlib.sha256(data).hexdigest(), INDEX)
        archive = json.loads(data)
        self.assertEqual(archive['schema'], 'keruba-ext4-interrupted-copies/1')
        launches = (ROOT / 'interrupted.json').read_bytes()
        self.assertEqual(archive['interrupted_sha256'], hashlib.sha256(launches).hexdigest())
        self.runs = json.loads(launches)['runs']
        self.images = archive['images']

    def test_observed_images_match_the_retained_launch_records(self):
        self.assertEqual(set(self.images), {'base', 'g8b-a', 'g9-a', 'g11-a', 'g11-a-repair'})
        starting = self.images['base']['external_sha256']
        self.assertEqual({run['before'] for run in self.runs.values()}, {starting})
        self.assertEqual(len({r['external_sha256'] for r in self.images.values()}), 4)
        for key, image in self.images.items():
            with self.subTest(key=key):
                self.assertEqual(image['size_bytes'], 2 << 30)
                self.assertLess(datetime.fromisoformat(image['read_utc']),
                                datetime.fromisoformat(image['finished_utc']))
                self.assertEqual(image['input_sha256'], starting)
                self.assertEqual(image['external_recheck_sha256'], image['external_sha256'])
                self.assertRegex(image['external_sha256'], r'^[0-9a-f]{64}$')
                if key == 'base':
                    self.assertNotIn('journal_only', image)
                    self.assertFalse(any('needs_recovery' in s for s in image['flags']))
                    continue
                run = self.runs[key.removesuffix('-repair')]
                self.assertEqual(image['launch_sha256'], run['evidence']['launch.json']['sha256'])
                self.assertNotEqual(image['external_sha256'], starting)
                self.assertTrue(any('needs_recovery' in s for s in image['flags']))
                self.assertIn('skipping journal recovery', image['readonly']['output'])
                self.assertEqual(image['journal_only']['command'], 'e2fsck -p -E journal_only')
                self.assertEqual(image['journal_only']['exit'], 0)
                self.assertFalse(any('needs_recovery' in s for s in image['after_flags']))
                self.assertNotEqual(image['external_sha256'], image['after_journal_sha256'])

    def test_journal_recovery_and_separate_repair(self):
        first = self.images['g11-a']
        second = self.images['g11-a-repair']
        for key in ('external_sha256', 'flags', 'readonly', 'after_check', 'after_flags'):
            self.assertEqual(first[key], second[key])
        for check in ('readonly', 'after_check'):
            report = first[check]
            self.assertEqual(report['exit'], 0)
            self.assertEqual(report['output'].count('Fix? no'), 2)
            self.assertIn('Free blocks count wrong (210638, counted=208583)', report['output'])
            self.assertIn('Free inodes count wrong (10907, counted=10889)', report['output'])
        self.assertNotIn('repair', first)
        self.assertEqual(second['repair']['command'], 'e2fsck -fp')
        self.assertEqual(second['repair']['exit'], 1)
        self.assertNotEqual(second['after_repair_sha256'], second['after_journal_sha256'])
        self.assertFalse(any('needs_recovery' in s for s in second['repaired_flags']))
        for check in (self.images['base']['readonly'], self.images['g8b-a']['after_check'],
                      self.images['g9-a']['after_check'], second['verify']):
            self.assertEqual((check['command'], check['exit']), ('e2fsck -fn', 0))
            self.assertEqual(len(check['output'].splitlines()), 7)
            self.assertEqual(re.findall(r'^Pass (\d):', check['output'], re.M), list('12345'))
            self.assertNotRegex(check['output'].lower(), 'warning|wrong|fix\\?|skipping')
        stats = {line.split(':')[0]: int(line.split(':')[1]) for line in second['counts']}
        files = stats['Inode count'] - stats['Free inodes']
        blocks = stats['Block count'] - stats['Free blocks']
        self.assertIn(f'{files}/65536 files', second['verify']['output'])
        self.assertIn(f'{blocks}/524288 blocks', second['verify']['output'])

    def test_host_volume_disappeared_during_three_boots(self):
        raw = (ROOT / 'host-removal.json').read_bytes()
        self.assertEqual(hashlib.sha256(raw).hexdigest(),
                         '990bc90f99a8fd06a5e1de476d24337d2342adc2277abb0dcb49a2e4f90e162b')
        host = json.loads(raw)
        self.assertEqual(host['schema'], 'keruba-external-removal/1')
        self.assertEqual(host['interrupted_sha256'],
                         hashlib.sha256((ROOT / 'interrupted.json').read_bytes()).hexdigest())
        self.assertEqual(host['transport'], 'USB')
        path, volume = host['path_event'], host['volume_event']
        self.assertIn('Disk disappeared at $VOLUME', path['message'])
        self.assertEqual(volume['event'], 'addDisappearedDisk')
        self.assertIs(volume['mounted'], True)
        self.assertIs(volume['apfs_uuid_match'], True)
        start = datetime.fromisoformat(path['time_utc'])
        later = datetime.fromisoformat(volume['time_utc'])
        self.assertLess(start, later)
        self.assertLess((later - start).total_seconds(), 1)
        self.assertEqual(set(host['links']), set(self.runs))
        for key, boot in self.runs.items():
            with self.subTest(key=key):
                files = boot['evidence']
                self.assertEqual(host['links'][key], files['launch.json']['sha256'])
                self.assertLess(datetime.fromisoformat(files['stdin.bin']['mtime_utc']), start)
                self.assertGreater(datetime.fromisoformat(files['serial.bin']['mtime_utc']), later)
        linux = self.runs['g11-a']
        before = datetime.fromisoformat(linux['evidence']['launch.json']['mtime_utc'])
        self.assertAlmostEqual((start - before).total_seconds(), 211.093, places=3)
        self.assertTrue(linux['serial_io_lines'][0].startswith('[  210.391101] I/O error, dev vda'))

    def test_external_launch_records_and_power_down_markers(self):
        raw = gzip.decompress((ROOT / 'external-launches.json.gz').read_bytes())
        self.assertEqual(hashlib.sha256(raw).hexdigest(),
                         'fb660e19fb384b32ebbecad0e98702bec892c30cacb17d5a636b03aec344be3b')
        archive = json.loads(raw)
        self.assertEqual(archive['schema'], 'keruba-external-launches/1')
        first, last = (datetime.fromisoformat(archive[k]) for k in ('start_utc', 'end_utc'))
        self.assertEqual((last - first).total_seconds(), 86400)
        event = json.loads((ROOT / 'host-removal.json').read_bytes())['path_event']
        lost = datetime.fromisoformat(event['time_utc'])
        counts, errors = Counter(), set()
        for rec in archive['runs']:
            start = datetime.fromisoformat(rec['launch_mtime_utc'])
            end = datetime.fromisoformat(rec['last_mtime_utc'])
            self.assertTrue(first <= start < end <= last)
            self.assertEqual(rec['qemu_status'], 0)
            counts[rec['access'], rec['end']] += 1
            self.assertEqual(rec['disk_error'], start < lost < end)
            if rec['disk_error']:
                errors.add((rec['launch_sha256'], rec['serial_sha256'], rec['stderr_sha256']))
            else:
                self.assertEqual(rec['stderr_sha256'], hashlib.sha256(b'').hexdigest())
        self.assertEqual(counts, {('rw', 'linux-power-down'): 281, ('rw', 'keruba-power-down'): 309,
                                  ('rw', 'interrupted'): 3, ('ro', 'linux-power-down'): 22,
                                  ('ro', 'keruba-power-down'): 23, ('ro', 'network-device-missing'): 2})
        self.assertEqual(errors, {
            tuple(boot['evidence'][f]['sha256'] for f in ('launch.json', 'serial.bin', 'qemu-stderr.bin'))
            for boot in self.runs.values()
        })
