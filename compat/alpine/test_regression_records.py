# SPDX-License-Identifier: MIT
"""Check retained Alpine regression summaries offline."""
from hashlib import sha256
from itertools import product
import json
from pathlib import Path
import unittest

from compat.alpine import check
from compat.x86_64.alpine import check as x86_check
from compat.x86_64.alpine import console as x86_console


RESULTS = Path(__file__).resolve().parents[1] / 'results'
CPUS = (1, 4)
FIXTURE = {'alpine_release': '3.25.1', 'apk_tools': '3.0.12-r0', 'openrc': '0.64.3'}
GUESTS = {
    'arm64': (check.ARM, check.SCHEMA, check.ROOT_SHA, check.REF.LINUX_IMAGE_SHA),
    'x86_64': (x86_check.GUEST, x86_check.SCHEMA, x86_check.ROOT_SHA, x86_check.X86['LINUX_SHA']),
}
QEMU = {
    'arm64': ('bc1a2abefbf006430f8aac798aaaf66e64e1c4888e8778ccbcd817267a736522',
              check.REF.QEMU_VERSION),
    'x86_64': ('88fb2f499f4851e7eb66fbac5f9e9e337202c3d108b482cae010c8d895f66b59',
               'QEMU emulator version 9.2.1 (Debian 1:9.2.1+ds-1ubuntu5.2)'),
}
# Add the full revision and build-manifest digests here for another run of this fixture.
REVISIONS = {
    'cba3a93f975fdd7baa93929e38b53fe5f0c29d40': {
        'arm64': {
            'disk': '5a79eafaeab76e33ca05051e5458e4d599f2e6c6890a40f0d49eb0e45550bfa0',
            'network-and-disk': 'd656cdc40d633dd72922f519d0bced4de30eb7d82aba589a05cec36f98fdd502',
        },
        'x86_64': {
            'disk': '3f60ce7ad00681e745fba4424a818c8952e919c562e8a372feb24e5c758088d2',
            'network-and-disk': 'bc8c72d0fb68434dd32287926ec319f7777521200ef6d2b38cdbab50d39736fb',
        },
    },
}


def load(commit, name):
    path = RESULTS / f'thread-regression-{commit[:7]}' / f'{name}.json'
    return json.loads(path.read_text())


def lines_sha256(lines):
    return sha256(('\n'.join(lines) + '\n').encode()).hexdigest()


class AlpineRegressionRecords(unittest.TestCase):
    def check_provenance(self, record, commit, profile, fixture):
        self.assertEqual(record['keruba_commit'], commit)
        self.assertEqual(record['keruba_build_profile'], profile)
        self.assertEqual(record['keruba_release'], '6.12.121-keruba')
        self.assertEqual(record['linux_release'], check.REF.LINUX_VERSION)
        self.assertEqual(record['fixture'], fixture)

    def check_disk_boots(self, result, guest):
        plan = [(cpus, *step) for cpus in CPUS for step in check.plan(cpus)]
        self.assertEqual([boot['boot'] for boot in result['boots']], [ticket for _, ticket, _, _ in plan])
        fsck_by_step = {}
        for (cpus, ticket, system, action), boot in zip(plan, result['boots']):
            with self.subTest(boot=ticket):
                if ticket.startswith(f'{cpus}cpu-01-'):
                    disk = result['base_sha256']
                    history = []
                self.assertEqual(boot['disk_before'], disk)
                disk = boot['disk_after']
                self.assertRegex(disk, r'\A[0-9a-f]{64}\Z')
                self.assertNotEqual(boot['disk_before'], disk)

                history.append(ticket)
                expected = check.expected(cpus, system, action, history, guest=guest)
                self.assertEqual(boot['observations_sha256'], lines_sha256(expected))
                capture = boot['sha256']
                self.assertEqual(set(capture), {'serial.bin', 'argv.json', 'stdin.bin',
                                                'status.json', 'qemu-stderr.bin'})
                for digest in capture.values():
                    self.assertRegex(digest, r'\A[0-9a-f]{64}\Z')
                sent = b''.join(request for _, request in check.drive(ticket, action, arch=guest.arch))
                self.assertEqual(capture['stdin.bin'], sha256(sent).hexdigest())
                self.assertEqual(capture['status.json'], sha256(b'0\n').hexdigest())
                self.assertEqual(capture['qemu-stderr.bin'], sha256(b'').hexdigest())

                fsck = boot['e2fsck']
                self.assertRegex(fsck, r'\A(?:/tmp/image|\./image): [0-9]+/4096 files '
                                       r'\([0-9]+\.[0-9]+% non-contiguous\), [0-9]+/16384 blocks\Z')
                step = (system, action)
                self.assertEqual(fsck, fsck_by_step.setdefault(step, fsck))

    def test_openrc_reviewed_results(self):
        for commit, builds in REVISIONS.items():
            for arch, (guest, schema, base, linux) in GUESTS.items():
                with self.subTest(commit=commit, architecture=arch):
                    record = load(commit, f'{arch}-alpine')
                    self.assertEqual(record['schema'], 'keruba-alpine-openrc-regression/1')
                    self.assertEqual(record['architecture'], arch)
                    self.check_provenance(record, commit, 'disk', FIXTURE)
                    result = record['result']
                    source = json.dumps(result, indent=2, sort_keys=True) + '\n'
                    self.assertEqual(record['evidence'], {
                        'type': 'reviewed-result-summary',
                        'offline_review': 'passed',
                        'source_result_sha256': sha256(source.encode()).hexdigest(),
                    })
                    self.assertEqual(result['schema'], schema)
                    self.assertEqual(result['cpus'], list(CPUS))
                    self.assertEqual(result['kernel_sha256'], {'keruba': builds[arch]['disk'], 'linux': linux})
                    self.assertEqual(result['base_sha256'], base)
                    self.assertEqual(result['session_sha256'], sha256(check.session(guest.arch)).hexdigest())
                    self.assertEqual((result['qemu_sha256'], result['qemu_version']), QEMU[arch])
                    if arch == 'x86_64':
                        self.assertEqual(result['accel'], 'kvm')
                    self.check_disk_boots(result, guest)

    def test_ssh_console_summaries(self):
        for commit, builds in REVISIONS.items():
            with self.subTest(commit=commit):
                record = load(commit, 'alpine-ssh')
                self.assertEqual(record['schema'], 'keruba-alpine-ssh-regression/1')
                self.check_provenance(record, commit, 'network-and-disk', {
                    **FIXTURE,
                    'dropbear_release': '2026.95',
                    'x86_64_template_sha256': x86_console.TEMPLATE_SHA,
                })
                self.assertEqual(record['evidence'], {
                    'type': 'console-check-stdout-summary',
                    'keruba_image_hash_source': 'build-manifest',
                })
                self.assertEqual(record['x86_64_accel'], 'kvm')
                self.assertEqual(record['kernels'], {
                    arch: {'keruba_build_sha256': builds[arch]['network-and-disk'], 'linux_sha256': linux}
                    for arch, (_, _, _, linux) in GUESTS.items()
                })

                sessions = record['sessions']
                self.assertEqual([(s['architecture'], s['cpus'], s['system']) for s in sessions],
                                 list(product(GUESTS, CPUS, ('linux', 'keruba'))))
                for session in sessions:
                    system, cpus = session['system'].capitalize(), session['cpus']
                    with self.subTest(architecture=session['architecture'], cpus=cpus, system=system):
                        count = '1 CPU' if cpus == 1 else f'{cpus} CPUs'
                        lines = [
                            f'Preparing disposable Alpine on {system} with {count}',
                            'Booting the disk and waiting for OpenRC',
                            'PASS command, exit 37 and /dev/pts/0',
                            'Clean shutdown and filesystem check',
                        ]
                        self.assertEqual(session['stdout_summary'], lines)
                        self.assertEqual(session['stdout_sha256'], lines_sha256(lines))
