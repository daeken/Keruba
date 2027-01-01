# SPDX-License-Identifier: MIT
"""Exercise the archived boot, handoff, journal and latency checks."""

import copy
import gzip
import json
from pathlib import Path
import runpy
import unittest


S = runpy.run_path(str(Path(__file__).with_name('steady_record.py')))
ROOT = S['ROOT']


class RepeatedServiceTests(unittest.TestCase):
    def test_all_comparisons(self):
        results = S['review']()
        expected = {f'raid-{mode}-{machine}{cpus}' for machine in ('a', 'x')
                    for cpus in (1, 4) for mode in ('plain', 'timed', 'window')}
        self.assertEqual(set(results), expected | {'ram-plain-x4'})
        for name, run in results.items():
            with self.subTest(name=name):
                cpu = name.split('-')[-1]
                arch = {'x': 'x86_64', 'a': 'aarch64'}[cpu[0]]
                gate = ROOT.parent / 'thread-gate-b216ca6' / f'{arch}.json'
                standard = json.loads(gate.read_bytes())
                self.assertEqual(standard['build']['git_commit'], S['REVISION'])
                base = standard['server']['pool'][cpu[1]]
                self.assertEqual(run['inputs'], dict(disk=base['disk_sha256'],
                                                     qemu=base['qemu_sha256'], **base['kernels']))
                for writer in ('keruba', 'linux'):
                    stats = run['writers'][writer]
                    self.assertEqual(stats['rows'], 256)
                    self.assertEqual(stats['fds'], 3)
                    self.assertEqual('interval' in stats, '-window-' in name)
                    self.assertEqual('bytes' in stats, '-window-' in name)
                    self.assertGreater(stats['elapsed_ns'], 0)
                    self.assertLessEqual(stats['peak_growth_kib'], 4096)

    def test_timing_data_is_bound_to_its_own_launch(self):
        ref = json.loads((ROOT.parent / 'thread-compression-20270101/references.json').read_bytes())
        for machine, arch in (('x', 'x86_64'), ('a', 'aarch64')):
            data = json.loads(gzip.decompress((ROOT / f'raid-timed-{machine}4.json.gz').read_bytes()))
            for mode in ('another-boot', 'launch'):
                with self.subTest(arch=arch, mode=mode), self.assertRaises(ValueError):
                    changed = copy.deepcopy(data)
                    target = changed['logs']['linux']
                    if mode == 'another-boot':
                        target['latency'] = changed['logs']['keruba']['latency']
                    else:
                        target['launch_sha256'] = 'e' * 64
                    S['replay'](changed, arch, 4, True, ref[arch])

    def test_a_clean_exit_cannot_replace_an_observation(self):
        pilot = json.loads(gzip.decompress((ROOT / 'ram-plain-x4.json.gz').read_bytes()))
        ref = json.loads((ROOT.parent / 'thread-compression-20270101/references.json').read_bytes())
        for fields, replacement in [
                (('report', 'boots', 3, 'before'), 'f' * 64),
                (('report', 'boots', 1, 'steady', 'rss_kib', 63), 1),
                (('report', 'boots', 2, 'steady', 'journal_sha256'), 'c' * 64),
                (('logs', 'linux-to-keruba', 'input_sha256'), 'b' * 64),
                (('logs', 'linux', 'launch', 'argv', 0), 'different'),
                (('logs', 'keruba-to-linux', 'stderr_sha256'), 'd' * 64),
                (('logs', 'keruba', 'status'), 1),
                (('logs', 'linux', 'latency'), {}),
                (('report', 'block_latency'), True)]:
            with self.subTest(fields=fields), self.assertRaises(ValueError):
                changed = copy.deepcopy(pilot)
                field = changed
                for key in fields[:-1]:
                    field = field[key]
                field[fields[-1]] = replacement
                S['replay'](changed, 'x86_64', 4, False, ref['x86_64'])

    def test_missing_timing_data_is_not_a_plain_boot(self):
        ref = json.loads((ROOT.parent / 'thread-compression-20270101/references.json').read_bytes())
        data = json.loads(gzip.decompress((ROOT / 'raid-timed-x4.json.gz').read_bytes()))
        del data['logs']['linux-to-keruba']['latency']
        with self.assertRaisesRegex(ValueError, 'missing or unexpected timing record'):
            S['replay'](data, 'x86_64', 4, True, ref['x86_64'])
