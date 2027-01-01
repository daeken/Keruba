# SPDX-License-Identifier: MIT
"""Check both saved controls and reject incorrect lifetime claims."""

from copy import deepcopy
from pathlib import Path
import json
import runpy
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'reclaim.py'))
REPORTS = HERE.parent / 'results' / 'thread-reclamation-aeedbe7'


def report(arch='aarch64'):
    return json.loads((REPORTS / f'{arch}.json').read_bytes())


class Reclamation(unittest.TestCase):
    def test_linux_and_two_distinct_keruba_images(self):
        pins = {
            'aarch64': ('24c2158ec934c6f04d0a984db6f638b0fe07c008e5f491a5b5da20be12f21cec',
                        '84653f815516a9eb6969993b280763b557c0f99f7e522a10539f2a57a7b2ac30', (301, 303)),
            'x86_64': ('8d500fd90dc11dc4844712292bec9e8bf7d0b81ca2d1aadac21fe89a579710ec',
                       '966d70d6af87ab16b76fb636cb6263117b88091104294f52a52c8a6d9eb17e69', (302, 304)),
        }
        for arch, (standard, diagnostic, frames) in pins.items():
            with self.subTest(arch=arch):
                data = report(arch)
                inputs = data['inputs']['sha256']
                self.assertEqual((inputs['keruba'], inputs['diagnostic']), (standard, diagnostic))
                self.assertEqual(CHECK['validate'](data), frames)
                for b in data['boots']:
                    if b['guest'] == 'diagnostic':
                        self.assertEqual(b['resources']['limits']['limit_errors'], 1)
                        self.assertEqual(b['resources']['limits']['first_limit_errno'], 12)

    def test_heap_fix_removes_the_startup_failure_at_the_same_frame_count(self):
        root = REPORTS.parent / 'thread-reclamation-cba3a93'
        pins = {
            'aarch64': ('03e343871e1e2ecf5772ad2cc44d958046b96af23e731a45c8a189d0603e2040',
                        'cbb0e170399c9526b137d70046b5011a36507182e9bde3ab8f15c423ba083104'),
            'x86_64': ('894e1679d35590182fc7ccb000e2e50a73bf2646f998411de9d82f40c1f1684e',
                       'f56d738f9105e7623ac38644b5a974f29178f19e452cd0f5f1661c5efc86c35b'),
        }
        for arch, expected in pins.items():
            with self.subTest(arch=arch):
                before = report(arch)
                after = json.loads((root / f'{arch}.json').read_bytes())
                self.assertEqual(CHECK['validate'](before), CHECK['validate'](after))
                hashes = after['inputs']['sha256']
                self.assertEqual((hashes['keruba'], hashes['diagnostic']), expected)
                for field in ('payloads', 'init_sha256', 'loader_sha256', 'source_sha256',
                              'runner_sha256', 'decoder_sha256'):
                    self.assertEqual(before['inputs'][field], after['inputs'][field])
                for field in ('linux', 'qemu', 'recipe'):
                    self.assertEqual(before['inputs']['sha256'][field], hashes[field])
                for boot in after['boots']:
                    if boot['guest'] == 'diagnostic':
                        self.assertEqual(boot['resources']['limits'], dict(
                            first_limit_call=0, first_limit_errno=0, limit_errors=0))

    def test_growth_in_any_pool_fails_even_with_successful_powerdown(self):
        for name in CHECK['CAPACITY']:
            with self.subTest(pool=name):
                data = report()
                pool = data['boots'][-1]['resources']['pools'][name]
                pool['last'] += 1
                pool['peak'] = max(pool['peak'], pool['last'])
                with self.assertRaisesRegex(ValueError, 'not reclaimed|frame count'):
                    CHECK['validate'](data)

    def test_zero_cycle_control_can_finish_on_cpu_zero_only(self):
        data = report()
        baseline = data['boots'][11]
        self.assertEqual((baseline['cycles'], baseline['cpus']), (0, 4))
        self.assertEqual(baseline['resources']['issued'], 0)
        CHECK['validate'](data)
        for row in data['boots'][-1]['shutdown']['per_cpu'][1:]:
            row['runs'] = 0
        with self.assertRaisesRegex(ValueError, 'worker'):
            CHECK['validate'](data)

    def test_missing_boot_or_relabelled_build_fails(self):
        data = report()
        data['boots'].pop(0)
        with self.assertRaisesRegex(ValueError, 'boot matrix'):
            CHECK['validate'](data)
        data = report()
        hashes = data['inputs']['sha256']
        hashes['diagnostic'] = hashes['keruba']
        with self.assertRaisesRegex(ValueError, 'kernel identities'):
            CHECK['validate'](data)

    def test_fewer_workers_lost_tickets_incomplete_teardown_and_new_limits_fail(self):
        original = report()
        for change in (
            lambda r: r.update(pool_stage='before-drain'),
            lambda r: r.update(state='shutdown-error'),
            lambda r: r.update(collected=r['collected'] - 1),
            lambda r: r.update(returned=r['returned'] - 1),
            lambda r: r['limits'].update(limit_errors=2),
            lambda r: r['pools']['tasks'].update(peak=4),
            lambda r: r['pools']['shared_pages'].update(peak=0),
            lambda r: r['pools']['waiting'].update(peak=0),
        ):
            data = deepcopy(original)
            change(data['boots'][-1]['resources'])
            with self.assertRaises(ValueError):
                CHECK['validate'](data)

    def test_reboot_is_the_only_call_that_does_not_return(self):
        event = dict(operation=142, tid=1, phase='dispatch', call=19)
        data = dict(schema='keruba-diagnostics/1', state='powered-off', pool_stage='drained',
                    incomplete=[], tickets=[], pools={}, active=[event], history=[event],
                    counters=dict(device_timeouts=0, writeback_errors=0, outstanding=0,
                                  calls=19, returned=18, issued=3, collected=3, blocked=2,
                                  serving=19, limit_errors=0, fd_limit_errors=0,
                                  first_limit_errno=0, first_limit_call=0))
        CHECK['measurements'](data)
        for edit in (dict(active=[]), dict(active=[event, event]), dict(history=[dict(event, call=9)]),
                     dict(active=[dict(event, operation=98)]), dict(tickets=[{'outstanding': 1}]),
                     dict(incomplete=[1])):
            with self.assertRaises(ValueError):
                CHECK['measurements']({**data, **edit})


if __name__ == '__main__':
    unittest.main()
