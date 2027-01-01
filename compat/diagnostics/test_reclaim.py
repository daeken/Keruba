# SPDX-License-Identifier: MIT
"""Check both saved controls and reject incorrect lifetime claims."""

from copy import deepcopy
from hashlib import sha256
from pathlib import Path
import json
import runpy
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'reclaim.py'))
REPORTS = HERE.parent / 'results' / 'thread-reclamation-aeedbe7'


def report(arch='aarch64', revision='aeedbe7'):
    root = REPORTS.parent / f'thread-reclamation-{revision}'
    return json.loads((root / f'{arch}.json').read_bytes())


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

    def test_drained_protocol_reaches_the_same_resource_counts(self):
        root = REPORTS.parent / 'thread-reclamation-b5a1833'
        pins = {
            'aarch64': ('deafd5521dd3042ebf2e3e3aa03b04e384691b50686691fb1bfaed6a6b34b3cb',
                        'a65d318094b75e764f70388b88ab9bf398280c4ef55f8b9a78bf3ba59d2a7c13'),
            'x86_64': ('f1a9fb70232ba95190460b20fe960aff2cef5e07f1b333b8394f231f39abead3',
                       '02002d1fbdbfcd9f15b4f4766a6ca3769b932839e5d9bb3d020dfdcccbd9bd6c'),
        }
        for arch, pair in pins.items():
            with self.subTest(arch=arch):
                current = json.loads((root / f'{arch}.json').read_bytes())
                prior = json.loads((REPORTS.parent / 'thread-reclamation-cba3a93' / f'{arch}.json').read_bytes())
                self.assertEqual(CHECK['validate'](current), CHECK['validate'](prior))
                inputs = current['inputs']
                self.assertEqual(inputs['source_sha256'],
                                 'dc2a4952ae7a4f896f12d741967a35686a006be8ad8de5b37eaef6cc3004deb2')
                self.assertEqual(tuple(inputs['sha256'][name] for name in ('keruba', 'diagnostic')), pair)
                for name in ('linux', 'qemu'):
                    self.assertEqual(inputs['sha256'][name], prior['inputs']['sha256'][name])
                for name in ('runner_sha256', 'decoder_sha256', 'loader_sha256'):
                    self.assertEqual(inputs[name], prior['inputs'][name])
                for old, new in zip(prior['boots'], current['boots'], strict=True):
                    if new['guest'] == 'diagnostic':
                        self.assertEqual(new['resources']['limits'], old['resources']['limits'])
                        for pool in CHECK['CAPACITY']:
                            for when in ('initial', 'last'):
                                self.assertEqual(new['resources']['pools'][pool][when],
                                                 old['resources']['pools'][pool][when])

    def test_reclamation_repeats_with_the_same_controls(self):
        revisions = {
            '48db0b5': {
                'aarch64': (
                    'e6d0ad77d92b011447a7ec209a33fb4ffaff0e97ae1cb0df9d76ae896f93a100',
                    'bdce54aecfd58f1bec36e228e7f8ddc87cc373c717f47d83df3c3676972be202',
                    'c9fae43d41f540126556c6f451c5ad8b0d911372c88b5224f42212f849824326',
                ),
                'x86_64': (
                    '890388e243298c689177278eef5aa39f788ce55a9b0dd3a8f87e24439ce2f5e5',
                    '694d6daa612a9b123ffb63265db9119639cd664e7a2f11c6800c74342e1a3b0b',
                    'debe95a4d5bea2be0c3bc1baa93618990544e26deb6d117e1da21458e4d06c62',
                ),
            },
            '4da7c1d': {
                'aarch64': (
                    '46850f7145a7cef1199373883a4ccc73be13b9dfdd26eba6324d5f3ecfe68052',
                    '70b8ed0507af16f0807009c6add59799c1bc849a5e573c3a9c9d6ee4a462c58c',
                    'a4f516ea12c1a79099c3f086b91cf502a6f73ffb40d9156047d9a9e423250197',
                ),
                'x86_64': (
                    '921dbd102e7713f936874ef2fbf4b25bac519f1e7b4f6f3433195dc98e34ee8b',
                    '5c384380a11d8b94997e66c91cb7ce42072c4139f4c5df4840fdb6be372cd101',
                    'bbaf3db3ee951c4023e49546be25453d087d242ad7efbb299bccbf1ec426e48b',
                ),
            },
            '5858c7a': {
                'aarch64': (
                    '334d90abb3a8d32562bf0bfeb824790efdd31a6ac74888c4a9ca2cbad152b38a',
                    '1e8136a9a1c7af7f9950198b15e89362cea6046df60c195caefe25b111e0345b',
                    '736005cd1956434cf416a7827c1c8dc8140458b9c42a6cb27ffd82be96243b94',
                ),
                'x86_64': (
                    '4a7f61499d9e6f4df9a591b4132eeb7de098e9669ba2bce337c3d64821e9c7b6',
                    'f2c8e069aecdb8aa301eed091da5b41ae37c1f9d92b03391bf22aee17db054eb',
                    'cbbf2434ec59303a3500c0bc9dec5a3d6b408603492c200310ea4fcc8f93cfd1',
                ),
            },
            'e025172': {
                'aarch64': (
                    '58a9b17a61cea27b05c80ae8230990b98735a626e4674a3220ae3c10b965c3ed',
                    '3307bc8c0cd1feb7783c2d415d145cdc430b8c1c4d3313bb3f9c224109596fad',
                    '3ef8291e0b67abccf7ae02f615151d5e50440bcd4c1b736a3dcd99dbe69a88b9',
                ),
                'x86_64': (
                    'a5c6a3ea7dab07d8699bfb2344d2dff78dd42cb3e93457f094e421fd7b7cc48c',
                    'f354d9751cd9bd183426a6a445983b60d9aa037a774aae34d8b29d16b49bb13f',
                    '796a379267d761b5d4c9e8dcebf2bd8c3d1455ee8d32f9a4c076b696a64188e9',
                ),
            },
            '51754dc': {
                'aarch64': (
                    'a7cc6c8c518796fe040ae7b88673de26a6a423f81bc1085cdb86306535bc157b',
                    '1b032b2a47f9db384afb4fc65a8d500d8b77c1e8ec8df2827bfa114a893c37f0',
                    '885bf3a8b40ccf8b16147a12550d482ea818a61c267d05152ea5effef861fa36',
                ),
                'x86_64': (
                    'fe0b3c8fcae63f0c0e3585df821e498a216ea125bf372d065958cfd7accf0336',
                    'ab4b375684c389b1f54ce6d7f8ffe72175e242c9da676717223a955f2ab0aa7f',
                    '0ae735504379663544bd104c3fd0db00e1f172472efd7f3b947ab12006008415',
                ),
            },
            '6760b70': {
                'aarch64': (
                    '62d448eea748f329f0644aa3a8428e3abe1a060e3ef529fafe1546410ea1f07d',
                    '8be909fe251ee7088ef987e24251f446607616aa6dfdba4097c6fa60635527c3',
                    '4bc7f9721acf6be6feaedc9a2e5c7e8e1d5d62a47f388b52b3a9049b1f041900',
                ),
                'x86_64': (
                    'f2213c26d37436f336c13598bebe759a50d62f6054a080d02da1c2afb737e093',
                    '6202eb09746294610e3330d411a07992415c93e5b322f49ddc29df4b2319b6df',
                    '1acd2fa864ab12ae799bec1c6efbffe7229dd382def1484b2c2f4d47dd595583',
                ),
            },
            'e7c85ad': {
                'aarch64': (
                    'e85d35f367fa8564c311349b9d98e13befe3c46bb60a7b75b3d3eccaf5bcf689',
                    '755d4e35b111a1f7e143d65fdccaaf342a0beb459bab3785cca54e4cc40be233',
                    'bf28d9d7cd007aa92ba0879ff6fb5f0f6ab85fbf121bdffe2b541cece84df915',
                ),
                'x86_64': (
                    '074669a14eca7a6c6dbf1bab84e144255e5445364b6386729026e59993bd1f8f',
                    '70f1476e6205f3ad1aeb8b1da88bbab413170493b3bfaf8588ad12e3cf2c7ff7',
                    '0aa309b2ebd4f22beab7ab812f0ac932e5492f448340257298aad3de8f08b76f',
                ),
            },
        }
        for revision, pins in revisions.items():
            for arch, pin in pins.items():
                with self.subTest(revision=revision, arch=arch):
                    prior = report(arch, 'b5a1833')
                    current = report(arch, revision)
                    expected = deepcopy(prior['inputs'])
                    expected['sha256'].update(zip(('keruba', 'diagnostic', 'layout'), pin, strict=True))
                    if arch == 'aarch64' and revision != '48db0b5':
                        expected['sha256']['qemu'] = (
                            '69fbb908c063d8bf20f3f1ccaeca33f1f47c822630e8dba255873625382e9e37')
                    self.assertEqual(current['inputs'], expected)
                    self.assertEqual(CHECK['validate'](current), CHECK['validate'](prior))
                    for old, new in zip(prior['boots'], current['boots'], strict=True):
                        if new['guest'] == 'diagnostic':
                            self.assertEqual(new['resources']['limits'], old['resources']['limits'])
                            for pool in CHECK['CAPACITY']:
                                for when in ('initial', 'last'):
                                    self.assertEqual(new['resources']['pools'][pool][when],
                                                     old['resources']['pools'][pool][when])

    def test_interleaved_and_incomplete_linux_reports_stay_rejected(self):
        path = REPORTS.parent / 'thread-reclamation-b5a1833/rejected-linux.json'
        failed = json.loads(path.read_bytes())
        prior = report()['inputs']
        self.assertEqual(failed['source_sha256'], prior['source_sha256'])
        self.assertEqual(failed['linux_sha256'], prior['sha256']['linux'])
        self.assertEqual(failed['qemu_sha256'], prior['sha256']['qemu'])
        self.assertEqual([(a['cpus'], a['cycles']) for a in failed['attempts']], [(1, 32), (4, 0)])
        for attempt in failed['attempts']:
            self.assertEqual(attempt['qemu_status'], 0)
            self.assertEqual(attempt['fixture_sha256'], prior['payloads'][str(attempt['cycles'])])
            self.assertEqual(attempt['error'], 'missing or noncontiguous probe protocol')
            raw = attempt['serial_suffix'].encode('ascii')
            self.assertEqual(sha256(raw).hexdigest(), attempt['suffix_sha256'])
            probe = CHECK['suite'](attempt['cpus'], attempt['cycles'])
            with self.assertRaisesRegex(ValueError, attempt['error']):
                CHECK['PAIR']['parse_serial'](raw, 'linux', suite=probe)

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
