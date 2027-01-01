# SPDX-License-Identifier: MIT
"""Exercise the one-boot verifier reviewer with small in-memory test transcripts."""
from copy import deepcopy
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import gate
import linked
import run
from fixture import digest
from prove import cases
from verification.verify import linked_at

SAVED = HERE.parent / 'results/bootstrap-20270101/x86_64'


class GateTests(unittest.TestCase):
    def setUp(self):
        self.source = json.loads((SAVED / 'cycle/record.json').read_text())
        self.source['arch'] = 'x86_64'
        self.temp = TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def sample(self, role):
        # The first archive predates the one-boot command. Use its standalone
        # output and generate tiny one-test blocks for the linked section.
        before = (SAVED / 'standalone/standalone.serial.txt').read_text()
        blocks = run.outputs(before, linked.commands('standalone', 'x86_64'))
        linked_log = []
        verified = self.source['runs']['boot']['verified']
        revision = self.source['commit']
        for name in linked_at(revision):
            linked_log.append(f'== linked: {name}')
            for key in cases(True, revision=revision):
                if key.split('/')[0] == name and key != 'retirement/two-banks':
                    linked_log.append(f'verification results:: {verified[key]} verified, 0 errors')
            linked_log += ['proof rejected sample', f'test {name}::sample ... ok',
                           'test result: ok. 1 passed; 0 failed; 0 ignored;']
        log = '\n'.join(linked_log + ['== standalone proofs and tool checks'] + blocks[10:-1])
        results = blocks[:10] + [self.source['kernel'] + '  /work/kernel', '', log, blocks[1], '']
        header = before.split('builder# ', 1)[0]
        end = 'Keruba power down'
        if role == 'linux':
            header = 'Linux version 6.12.121\n'
            results[0] = 'Linux (none) 6.12.121 #1 SMP x86_64 GNU/Linux'
            end = 'reboot: Power down'
        text = header
        for command, result in zip(gate.commands('x86_64', 300), results, strict=True):
            text += 'builder# ' + command + '\n' + (result + '\n' if result else '')
            text += 'builder# ' + run.STATUS + '\n\nGuest status 0\n'
        return text + 'builder# ' + run.POWER_OFF + '\n' + end + '\n'

    def record(self, role):
        folder = self.root / role
        folder.mkdir()
        argv = run.machine('qemu-system-x86_64', '/boot/kernel', Path('/root.img'), False)
        launch = dict(argv=argv, lines=run.dialogue(gate.commands('x86_64', 300)))
        (folder / 'launch.json').write_text(json.dumps(launch))
        (folder / 'serial.log').write_text(self.sample(role))
        report = (SAVED / f'native/{role}.e2fsck.txt').read_text()
        (folder / 'e2fsck.log').write_text(report)
        (folder / 'root.img').write_bytes(b'private test data')
        out = self.root / 'evidence'
        out.mkdir(exist_ok=True)
        gate.capture(out / role, folder, self.source, role, 'kvm', 300)
        return out

    def test_complete_comparison_includes_tests_and_mutations(self):
        self.record('linux')
        output = self.record('second')
        matched = gate.check(output, self.source)
        self.assertEqual(matched['totals']['linked_suites'], 37)
        self.assertEqual(len(matched['rejections']['standalone']), 13)
        gate.compare(matched, dict(matched, log_sha256='1' * 64))
        for kind in ('tests', 'rejections'):
            changed = deepcopy(matched)
            changed[kind]['handoff'][0] = 'swapped case'
            with self.assertRaisesRegex(ValueError, 'handoff'):
                gate.check(output, self.source, changed)

    def test_wrong_source_or_status_and_partial_gate_are_rejected(self):
        text = self.sample('second')
        for before, after in (
            ('Guest status 0', 'Guest status 1'),
            (self.source['kernel'] + '  /work/kernel', '0' * 64 + '  /work/kernel'),
            ('verification/verify.py', 'verification/verify.py --linked'),
            ('== linked: handoff', '== linked: priority'),
            ('verification results:: 89 verified', 'verification results:: 88 verified'),
            ('ok: M2b planner verified and host-tested', 'unfinished'),
        ):
            changed = text.replace(before, after, 1)
            self.assertNotEqual(changed, text)
            with self.subTest(before=before), self.assertRaises(ValueError):
                gate.results(changed, 'second', self.source, 300)

    def test_command_replay_checks_disk_roles_network_and_limits(self):
        output = self.record('linux') / 'linux'
        with self.assertRaisesRegex(ValueError, 'settings'):
            gate.check_run(output, self.source, 'linux', settings=('kvm', 301))
        with self.assertRaisesRegex(ValueError, 'inputs'):
            gate.check_run(output, self.source, 'second')
        path = output / 'record.json'
        original = json.loads(path.read_text())
        for kind in ('kernel', 'disk', 'network', 'log'):
            record = deepcopy(original)
            if kind == 'network':
                argv = record['launch']['argv']
                argv[argv.index('-netdev') + 1] = 'user,id=net0,ipv6=off'
            elif kind == 'log':
                record['log_sha256'] = '0' * 64
            else:
                record['source'][kind] = '0' * 64
            path.write_text(json.dumps(record))
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                gate.check_run(output, self.source, 'linux')
        path.write_text(json.dumps(original))
        serial = output / 'serial.txt'
        serial.write_text(serial.read_text().replace('== linked: heap', '== linked: priority'))
        original['serial'] = digest(serial)
        path.write_text(json.dumps(original))
        with self.assertRaisesRegex(ValueError, 'linked suite'):
            gate.check_run(output, self.source, 'linux')


if __name__ == '__main__':
    unittest.main()
