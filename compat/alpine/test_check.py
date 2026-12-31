# SPDX-License-Identifier: MIT
"""Regression tests for the Alpine serial comparison and evidence review."""
from pathlib import Path
import runpy
import tempfile
import unittest

CHECK = runpy.run_path(str(Path(__file__).with_name('check.py')))
X86 = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'x86_64/alpine/check.py'))['GUEST']
TICKET = '4cpu-01-keruba-install'


def sample(guest=CHECK['ARM']):
    entry = 'CPL3' if guest.arch == 'x86_64' else 'EL0'
    lines = [
        f'Keruba {entry} /sbin/init entry=0xc069ddc sp=0x3feffe90', 'Keruba SMP online=4',
        f'   OpenRC 0.64.3 is starting up Linux 6.12.121-keruba ({guest.arch})',
        ' * Mounting /proc ... [ ok ]', ' * Mounting /run ... [ ok ]',
        ' * Caching service dependencies ... [ ok ]',
        ' * Setting hostname to alpine from /etc/hostname ... [ ok ]',
        ' * Starting local ... [ ok ]', "alpine:~# sh -eu", 'ALPINE-BEGIN',
    ]
    libraries = [item.replace('aarch64', guest.arch) for item in CHECK['APK_LIBS'] + CHECK['JQ_LIBS']]
    for item in CHECK['expected'](4, 'keruba', 'install', [TICKET], guest=guest):
        if item in libraries:
            item = f'\t{item} (0x400000)'
        lines.append(item)
    lines += ['ALPINE-END', 'STATUS-0', ' * Stopping local ... [ ok ]',
              'Keruba SMP outstanding_at_stop=0', 'Keruba SMP parked=3 migrations=1 overlap_ns=1',
              'Keruba power down']
    return ('\r\n'.join(lines) + '\r\n').encode()


class AlpineComparison(unittest.TestCase):
    def check(self, raw, history=None, *, baseline=False):
        return CHECK['check_serial'](raw, 4, 'keruba', 'install',
                                     [TICKET] if history is None else history, baseline=baseline)

    def test_plan_round_trip(self):
        for count in (1, 4):
            steps = list(CHECK['plan'](count))
            self.assertEqual(len({ticket for ticket, _, _ in steps}), 6)
            for system in ('linux', 'keruba'):
                actions = [a for _, s, a in steps if s == system]
                self.assertEqual(actions.count('install'), 1)
                self.assertEqual(actions.count('remove'), 1)
            for ticket, system, action in steps:
                drive = CHECK['drive'](ticket, action)
                request = drive[0][1]
                self.assertIn(f'{action} {ticket}'.encode(), request)
                self.assertNotIn(b'ALPINE-BEGIN', request)
                self.assertNotIn(b'STATUS-0', request)
                self.assertEqual(drive[-1][1], b'exit\n')

    def test_compare_loader_names_but_allow_different_addresses(self):
        raw = sample()
        self.assertEqual(self.check(raw), self.check(raw.replace(b'0x400000', b'0xff003000')))

    def test_disk_shutdown_error_fails_on_both_architectures_and_the_baseline(self):
        for guest, baseline in ((CHECK['ARM'], False), (CHECK['ARM'], True), (X86, False)):
            raw = sample(guest)
            if baseline:
                raw = raw.replace(b'Linux 6.12.121-keruba', b'Keruba 0.1.0')
            args = (4, 'keruba', 'install', [TICKET])
            CHECK['check_serial'](raw, *args, guest=guest, baseline=baseline)
            for error in (b'Keruba disk shutdown errno 5, offline check required\r\n',
                          b'Keruba disk shutdown errno 28, shared writeback failed, offline check required\n'):
                with self.subTest(arch=guest.arch, baseline=baseline, error=error):
                    dirty = raw.replace(b'Keruba power down', error + b'Keruba power down')
                    with self.assertRaisesRegex(ValueError, 'Keruba disk shutdown errno'):
                        CHECK['check_serial'](dirty, *args, guest=guest, baseline=baseline)

    def test_baseline_and_current_review_require_their_own_release(self):
        current = sample()
        baseline = current.replace(b'Linux 6.12.121-keruba', b'Keruba 0.1.0')
        self.assertNotEqual(self.check(current), self.check(baseline, baseline=True))
        with self.assertRaisesRegex(ValueError, 'boot event'):
            self.check(baseline)
        with self.assertRaisesRegex(ValueError, 'boot event'):
            self.check(current, baseline=True)
        self.assertEqual(CHECK['expected'](4, 'keruba', 'install', [TICKET])[0],
                         'Linux 6.12.121-keruba aarch64')
        self.assertEqual(CHECK['expected'](4, 'linux', 'install', [TICKET])[0],
                         'Linux 6.12.121 aarch64')

    def test_only_two_complete_linux_notices_are_recognized(self):
        latency = '[   18.071055] hrtimer: interrupt took 54876992 ns'
        for line in (latency, '[   40.981256] random: crng init done'):
            self.assertTrue(CHECK['linux_notice'](line))
            for partial in (line[1:], line + '10', '10' + line, line[:-1]):
                self.assertFalse(CHECK['linux_notice'](partial))
        self.assertFalse(CHECK['linux_notice']('[    0.023548] EXT4-fs error'))
        with self.assertRaises(ValueError):
            self.check(sample().replace(b'locks-ok', b'locks-ok\r\n' + latency.encode()))

    def test_wrong_boot_evidence_or_extra_output_is_rejected(self):
        raw = sample()
        for old, new in [
            (b'ALPINE-BEGIN', b'echo ALPINE-BEGIN'), (b'ALPINE-END', b'ALPINE-BEGIN'),
            (b'Linux 6.12.121-keruba aarch64', b'Linux 6.12.121 aarch64'),
            (b'\n4\r', b'\n1\r'), (b'3.25.1', b'3.25.0'), (b'/bin/busybox', b'/sbin/init'),
            (b'1021994', b'ef53'), (b'Mounting /run', b'Mounting /tmp'),
            (b'status: started', b'status: stopped'), (b'locks-ok', b'lock failed'),
            (b'libonig.so.5', b'libother.so.5'), (b'5304eeaf', b'5304eeac'),
            (b'30 packages', b'29 packages'), (b'\n10\r', b'\n11\r'),
            (b'GNU ed', b'extra output\r\nGNU ed'), (b'4cpu-01', b'1cpu-01'),
            (b'STATUS-0', b'STATUS-1'), (b'STATUS-0', b'STATUS-1\r\nSTATUS-0'), (b'STATUS-0', b'STATUS-0\r\nSTATUS-0'),
            (b'Stopping local', b'service failed'), (b'parked=3', b'parked=2'),
            (b'Keruba power down', b'timeout'),
        ]:
            with self.subTest(old=old, new=new), self.assertRaises(ValueError):
                self.assertIn(old, raw)
                self.check(raw.replace(old, new))
        with self.assertRaises(ValueError):
            self.check(raw, ['older-boot', TICKET])

    def test_command_cpu_disk_and_exit_must_match(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            current = folder / TICKET
            current.mkdir()
            kernel = folder / 'keruba.Image'
            disk = current / 'root.img'
            args = (current, 'qemu', kernel, 4, 'keruba', 'install', [TICKET], CHECK['ROOT_SHA'])
            for n, root in [(1, disk), (4, folder / 'wrong.img'), (4, disk)]:
                with self.subTest(cpus=n, disk=root):
                    command = CHECK['DISK']['fixture_command']('qemu', kernel, None, root, cpus=n, root=True)
                    path = current / 'argv.json'
                    CHECK['write_json'](path, command)
                    (current / 'status.json').write_text('1\n')
                    problem = 'QEMU exit' if root == disk and n == 4 else 'QEMU command'
                    with self.assertRaisesRegex(ValueError, problem):
                        CHECK['inspect_boot'](*args)
                    path.unlink()


if __name__ == '__main__':
    unittest.main()
