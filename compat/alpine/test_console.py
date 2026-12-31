# SPDX-License-Identifier: MIT
"""Host-only checks for the disposable Alpine console."""
import contextlib
import io
import json
from pathlib import Path
import runpy
import sys
import unittest

CONSOLE = runpy.run_path(str(Path(__file__).with_name('console.py')))


class Console(unittest.TestCase):
    def test_network_is_local_and_boot_uses_only_the_disk(self):
        for cpus in (1, 4):
            disk = Path('alpine with spaces,commas.img').resolve()
            args = CONSOLE['command']('qemu', Path('Image'), disk, 30221, cpus)
            self.assertEqual(args.count('-netdev'), 1)
            self.assertEqual(args[args.index('-netdev') + 1],
                             'user,id=net0,restrict=on,ipv6=off,hostfwd=tcp:127.0.0.1:30221-10.0.2.15:22')
            self.assertNotIn('-initrd', args)
            self.assertNotIn('-nic', args)
            self.assertEqual(args[args.index('-monitor') + 1], 'none')
            self.assertEqual(args[args.index('-smp') + 1], str(cpus))
            self.assertIn('root=/dev/vda', args[args.index('-append') + 1])
            self.assertIn('init=/sbin/init', args[args.index('-append') + 1])
            self.assertIn('virtio-rng-device,rng=rng0', args)
            self.assertEqual(args.count('-blockdev'), 1)
            device = json.loads(args[args.index('-blockdev') + 1])
            self.assertEqual(device['file']['filename'], str(disk))

    @unittest.skipUnless((CONSOLE['DROPBEAR'] / 'dropbearkey').is_file(), 'needs local Dropbear build')
    def test_image_additions_and_modes(self):
        items = {name: (mode, data) for name, mode, data in CONSOLE['additions'](b'public-line')}
        self.assertEqual(items.keys(), {'sbin/dropbear', 'sbin/dropbearkey', 'etc/local.d/console.start',
                                        'etc/local.d/console.stop', 'root/.ssh', 'root/.ssh/authorized_keys'})
        self.assertEqual(items['root/.ssh'], (0o700, None))
        self.assertEqual(items['root/.ssh/authorized_keys'], (0o600, b'public-line\n'))
        self.assertIn(b'/run/ssh_host_key', items['etc/local.d/console.start'][1])

    def test_pty_input_stays_open_until_exit(self):
        class Guest:
            def __init__(self, identity, pty_identity=None):
                self.identity = identity
                self.pty_identity = identity if pty_identity is None else pty_identity

            def command(self, command_text, *, pty=False):
                if 'uname -srm' not in command_text:
                    raise AssertionError('SSH command omits the kernel release')
                if pty:
                    output = f'{self.pty_identity}\r\n/dev/pts/0\r\nalpine-pty\r\n'.encode()
                    command = ("import select, sys; assert not select.select([0], [], [], 0.01)[0]; "
                               f"sys.stdout.buffer.write({output!r})")
                else:
                    for flag, field in (('s', 'ostype'), ('r', 'osrelease'), ('v', 'version')):
                        if f'test "$(uname -{flag})" = "$(cat /proc/sys/kernel/{field})"' not in command_text:
                            raise AssertionError(f'SSH command omits sysctl check for {field}')
                    output = (f'{self.identity}\nalpine\n4\n3.25.1\n/bin/busybox\ndefault\n'
                              'apk-tools 3.0.12-r0, compiled for aarch64.')
                    command = f'import sys; print({output!r}); sys.exit(37)'
                return [sys.executable, '-c', command]

        with contextlib.redirect_stdout(io.StringIO()):
            keruba = Guest('Linux 6.12.121-keruba aarch64')
            linux = Guest('Linux 6.12.121 aarch64')
            self.assertEqual(CONSOLE['check_client'](keruba, 4, 'Keruba', 5), 0)
            self.assertEqual(CONSOLE['check_client'](linux, 4, 'Linux', 5), 0)
            with self.assertRaises(CONSOLE['ERROR']):
                CONSOLE['check_client'](keruba, 1, 'Keruba', 5)
            with self.assertRaises(CONSOLE['ERROR']):
                CONSOLE['check_client'](linux, 4, 'Keruba', 5)
            with self.assertRaisesRegex(CONSOLE['ERROR'], 'PTY status'):
                CONSOLE['check_client'](Guest(keruba.identity, linux.identity), 4, 'Keruba', 5)


if __name__ == '__main__':
    unittest.main()
