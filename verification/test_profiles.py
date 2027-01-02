# SPDX-License-Identifier: MIT
"""Profile filters, live source references and the committed reader's guide."""
from copy import deepcopy
import json
import subprocess
import sys
import unittest

from verification import profiles, verify


INVENTORY = json.loads((profiles.HERE / 'inventory.json').read_bytes())
CLAIMS = INVENTORY['claims']


def subset(arch, root='initramfs', network=False, paired=False):
    tags = profiles.selected(arch, root, network, paired)
    return {item['id'] for item in CLAIMS if tags.intersection(item['profiles'])}


class ProfileTests(unittest.TestCase):
    def test_published_table_tracks_every_claim_and_location(self):
        table = profiles.render(CLAIMS)
        self.assertEqual(table, (profiles.HERE / 'profiles.md').read_text())
        for row in CLAIMS:
            self.assertEqual(table.count(f"| `{row['id']}` |"), 1)
        self.assertIn('Builds and call sites', verify.report(INVENTORY))

    def test_thread_and_host_scopes_do_not_depend_on_disk_or_network(self):
        core = {'M4-MMAP-PLACEMENT', 'M4-HEAP-RANGE', 'M4-EXEC-STACK', 'M4-FUTEX-WAIT', 'M4-FUTEX-WAKE', 'M4-FUTEX-REQUEUE',
                'M4-CPU-TIMERS', 'M4-FUTEX-ARGUMENTS', 'M4-CLEAR-TID', 'M4-ROBUST-OWNER', 'M4-ROBUST-LIST', 'M4-SHARED-EXEC',
                'M4-FILE-COPY', 'M4-FORK-CANCEL', 'M4-PRIVATE-FILES', 'M4-THREAD-MEMBERS', 'M4-THREAD-DETACH', 'M4-RESOURCE-LIFETIME', 'M4-MAILBOX-OWNERSHIP',
                'M4-EXECUTION-RESERVATIONS', 'M4-WORKER-RETURN',
                'M4-SCHEDULER-SELECTION', 'M4-COPY-ADMISSION', 'M4-INTERRUPTED-REGISTERS'}
        for arch in profiles.ARCHES:
            for root in profiles.ROOTS:
                for net in (False, True):
                    names = subset(arch, root, net)
                    self.assertTrue(core.issubset(names))
                    self.assertTrue(names.isdisjoint({'M2A-HOST-TRANSITIONS', 'M2B-WINDOW-TRANSITIONS',
                                                      'M2B-PLANNER-GEOMETRY', 'M6-NET-WIRE-ARP-REPLY'}))
                    self.assertEqual('M4-NET-PROFILE' in names, net or root == 'bootstrap')
                    self.assertEqual('M4-UNIX-SEND' in names, net or root == 'bootstrap')
                    self.assertEqual('M4-DATAGRAM-BATCH' in names, root == 'bootstrap')
                    self.assertEqual('M4-VIRTQUEUE-CURSOR' in names, net or root != 'initramfs')
                    self.assertEqual('M4-JOURNAL-ORDER' in names, root != 'initramfs')
                    self.assertIn('M4-SHARED-BUDGET', names)
                    self.assertEqual('M4-ANONYMOUS-WINDOW' in names, root in ('initramfs', 'disk'))
                    self.assertEqual('M4-SHARED-CACHE' in names, root in ('large-root', 'server-root', 'bootstrap'))

    def test_selects_the_actual_leaf_providers(self):
        for root in profiles.ROOTS:
            x86 = subset('x86_64', root)
            arm = subset('aarch64', root)
            self.assertTrue({'M4-BOOT-GEOMETRY', 'M4-USER-LEAF'}.issubset(arm - x86))
            self.assertIn('X86-USER-LEAF', x86 - arm)
            self.assertEqual('X86-PRIVATE-BANKS' in x86, root in ('large-root', 'server-root', 'bootstrap'))
            self.assertNotIn('X86-PRIVATE-BANKS', arm)
            self.assertEqual('ARM-BOOTSTRAP-BANKS' in arm, root == 'bootstrap')
            self.assertNotIn('ARM-BOOTSTRAP-BANKS', x86)
            self.assertEqual('M4-TEXT-LEAF' in arm, root in ('server-root', 'bootstrap'))
            self.assertEqual('X86-TEXT-LEAF' in x86, root in ('server-root', 'bootstrap'))
            self.assertNotIn('M4-TEXT-LEAF', x86)
            self.assertNotIn('X86-TEXT-LEAF', arm)
        view = profiles.render(CLAIMS, 'x86_64', 'server-root', True)
        self.assertIn('X86-TEXT-LEAF', view)
        self.assertNotIn('M4-USER-LEAF', view)
        self.assertNotIn('M2A-HOST-REVOKE', view)

    def test_xavier_claims_are_board_and_build_specific(self):
        views = {
            'fixed-initramfs': {'XAVIER-USER-LEAF'},
            'root': {'XAVIER-ROOT-WINDOW'},
            'capture': {'XAVIER-ROOT-WINDOW', 'XAVIER-CAPTURE-WINDOW'},
            'gpu': {'XAVIER-ROOT-WINDOW', 'XAVIER-GPFIFO-ENTRY', 'XAVIER-CE2-CURSOR', 'XAVIER-HOST1X-SYNCPOINT', 'XAVIER-KMS-COLOR', 'XAVIER-NVMAP-REGISTRATION', 'XAVIER-GV11B-LANE', 'XAVIER-DRM-SYNCOBJ-HANDLES', 'XAVIER-DRM-CLOSEFB'},
            'gpu-capture': {'XAVIER-ROOT-WINDOW', 'XAVIER-CAPTURE-WINDOW', 'XAVIER-GPFIFO-ENTRY', 'XAVIER-CE2-CURSOR', 'XAVIER-HOST1X-SYNCPOINT', 'XAVIER-KMS-COLOR', 'XAVIER-NVMAP-REGISTRATION', 'XAVIER-GV11B-LANE', 'XAVIER-DRM-SYNCOBJ-HANDLES', 'XAVIER-DRM-CLOSEFB'},
        }
        board = set().union(*views.values())
        for arch in profiles.ARCHES:
            for root in profiles.ROOTS:
                for network in (False, True):
                    for paired in (False, True):
                        self.assertTrue(subset(arch, root, network, paired).isdisjoint(board))
        command = [sys.executable, '-B', str(profiles.HERE / 'profiles.py'), '--xavier']
        for build, expected in views.items():
            with self.subTest(build=build):
                view = subprocess.check_output(command + [build], text=True)
                rows = [line for line in view.splitlines() if line.startswith('| `')]
                self.assertEqual(len(rows), len(expected))
                for name in expected:
                    self.assertTrue(any(row.startswith(f'| `{name}` | Verified |') for row in rows))

    def test_rejects_linux_options_in_xavier_view(self):
        command = [sys.executable, '-B', str(profiles.HERE / 'profiles.py'), '--xavier', 'root']
        for options in (['--arch', 'aarch64'], ['--root', 'disk'], ['--network'], ['--paired']):
            with self.subTest(options=options):
                result = subprocess.run(command + options, capture_output=True, text=True)
                self.assertEqual(result.returncode, 2)
                self.assertIn('error:', result.stderr)

    def test_local_withdrawal_is_only_in_paired_builds(self):
        names = {'M4-LOCAL-WITHDRAWAL', 'M4-PAIRED-TRANSFER', 'M4-PAIRED-TRAPS'}
        for arch in profiles.ARCHES:
            for root in profiles.ROOTS:
                for network in (False, True):
                    standard = subset(arch, root, network)
                    instrumented = subset(arch, root, network, paired=True)
                    self.assertEqual(names & standard, names if root in ('server-root', 'bootstrap') else set())
                    self.assertTrue(names.issubset(instrumented))
                    self.assertTrue(standard.issubset(instrumented))
                    self.assertIn('M4-MAILBOX-OWNERSHIP', standard)
                    for paired in (False, True):
                        view = profiles.render(CLAIMS, arch, root, network, paired)
                        for name in names:
                            self.assertEqual(name in view, paired or root in ('server-root', 'bootstrap'))

    def test_rejects_ambiguous_profiles_missing_calls_and_stale_anchors(self):
        claim = next(c for c in CLAIMS if c['id'] == 'M4-RESOURCE-LIFETIME')
        anchor = claim['call_sites'][0]
        for change in ({'profiles': []}, {'profiles': ['imaginary']}, {'profiles': ['linux', 'linux']},
                       {'profiles': ['contract']}, {'profiles': ['contract', 'linux']},
                       {'use': ' '}, {'call_sites': []},
                       {'call_sites': [anchor, anchor]}, {'call_sites': [dict(anchor, path='../other')]},
                       {'call_sites': [dict(anchor, anchor='removed_function()')]}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                profiles.validate([{**claim, **change}])
        inventory = deepcopy(INVENTORY)
        inventory['claims'][0]['call_sites'] = []
        with self.assertRaisesRegex(ValueError, 'call site'):
            verify.report(inventory)


if __name__ == '__main__':
    unittest.main()
