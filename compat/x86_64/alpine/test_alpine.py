# SPDX-License-Identifier: MIT
"""Host tests for the x86-64 Alpine fixtures and QEMU launches."""
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
X86 = runpy.run_path(str(HERE / 'check.py'))
BASE, CHECK, GUEST = (X86[name] for name in ('BASE', 'CHECK', 'GUEST'))
SSH = runpy.run_path(str(HERE / 'console.py'))
CONSOLE = SSH['CONSOLE']


class AlpineX86(unittest.TestCase):
    def test_input_architecture_and_offline_staging(self):
        inputs = list(BASE['inputs'](BASE['CACHE']))
        self.assertEqual(len(inputs), 18)
        self.assertEqual(len({path for path, *_ in inputs}), 18)
        self.assertTrue(all('/x86_64/' in url for _, url, *_ in inputs))
        self.assertEqual(len([dest for *_, dest in inputs if dest.startswith('extras/')]), 4)
        self.assertIn(b'ttyS0::wait:-/bin/sh', BASE['INITTAB'])
        self.assertNotIn(b'ttyAMA0', BASE['INITTAB'])
        command = BASE['tools']('true')
        for option, value in (('--platform', 'linux/amd64'), ('--network', 'none'), ('--pull', 'never')):
            self.assertEqual(command[command.index(option) + 1], value)

    def test_paired_commands_and_expected_architecture(self):
        for system in ('keruba', 'linux'):
            with self.subTest(system=system):
                args = CHECK['boot_command']('qemu', 'kernel', 'root.img', 4, system=system,
                                              guest=GUEST, accel='kvm')
                self.assertIn('pc-q35-9.2', args)
                self.assertIn('host,-x2apic', args)
                self.assertEqual(args[args.index('-smp') + 1], '4')
                self.assertEqual(args[args.index('-m') + 1], '512M')
                self.assertIn('root=/dev/vda', args[args.index('-append') + 1])
                self.assertEqual(args[args.index('-nic') + 1], 'none')
                self.assertNotIn('-initrd', args)
                self.assertEqual('-object' in args, system == 'linux')
                expected = CHECK['expected'](4, system, 'install', ['ticket'], guest=GUEST)
                self.assertEqual(expected[0], CHECK['system_name'](system) + ' x86_64')
                self.assertIn('/lib/ld-musl-x86_64.so.1', expected)
                self.assertIn('OK: 10.7 MiB in 30 packages', expected)
        request = CHECK['drive']('ticket', 'install', arch=GUEST.arch)[0][1]
        self.assertIn(b'/lib/ld-musl-x86_64.so.1', request)
        self.assertNotIn(b'aarch64', request)

    def test_ssh_is_loopback_only(self):
        disk = Path('with spaces,and comma.img').absolute()
        args = CONSOLE['command']('qemu', 'kernel', disk, 30221, 1, x86=True, accel='kvm')
        self.assertEqual(args[args.index('-netdev') + 1],
                         'user,id=net0,restrict=on,ipv6=off,hostfwd=tcp:127.0.0.1:30221-10.0.2.15:22')
        self.assertIn('virtio-rng-pci,disable-legacy=on,rng=rng0', args)
        self.assertIn('virtio-blk-pci,disable-legacy=on,drive=rootfs', args)
        self.assertNotIn('-initrd', args)
        device = json.loads(args[args.index('-blockdev') + 1])
        self.assertEqual(device['file']['filename'], str(disk))

    def test_ssh_refuses_an_unpinned_template_before_writing_a_copy(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            template = path / 'template.img'
            template.write_bytes(b'different image')
            with patch('subprocess.run') as run, self.assertRaisesRegex(CONSOLE['ERROR'], 'template SHA-256'):
                SSH['authorize_template'](path, template, b'public key')
            run.assert_not_called()
            self.assertEqual(template.read_bytes(), b'different image')
            self.assertFalse((path / 'root.img').exists())


if __name__ == '__main__':
    unittest.main()
