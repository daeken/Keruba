# SPDX-License-Identifier: MIT
"""Host checks for the x86-64 Alpine program comparison."""
import json
from pathlib import Path
import runpy
import tempfile
import unittest

PROGRAMS = runpy.run_path(str(Path(__file__).with_name('programs.py')))
PIE = b'\r\n'.join(PROGRAMS['PROBE']['EXPECTED']) + b'\r\n'
LINUX = b'Linux version 6.12.121 (test)\r\nsmp: Brought up 1 node, 4 CPUs\r\n'
MAPPER = PROGRAMS['MAPPER_OUTPUT']
LINUX_MAPPER = LINUX + MAPPER + b'Kernel panic - not syncing: ' + PROGRAMS['MAPPER_EXIT'] + b'\r\n'
KERUBA_MAPPER = (b'Keruba x86_64 / PVH 0x1580\nKeruba initrd 0x48000000..0x48001000, 16384 frames\n'
                 b'Keruba CPL3 /init entry=0x401000 sp=0x3feffe90\n' + MAPPER +
                 b'Keruba init wait status 0\nKeruba power down\n')


class TestX86Programs(unittest.TestCase):
    def test_q35_profiles(self):
        for cpus in (1, 4):
            disk = Path('probe disk,image.img').absolute()
            paired = PROGRAMS['command']('qemu', 'kernel', disk, 'probe', cpus, 'kvm')
            device = json.loads(paired[paired.index('-blockdev') + 1])
            self.assertEqual(device['file']['filename'], str(disk))
            self.assertTrue(device['read-only'] and device['file']['read-only'])
            self.assertEqual(paired[paired.index('-smp') + 1], str(cpus))
            self.assertIn('pc-q35-9.2', paired)
            self.assertIn('host,-x2apic', paired)
            self.assertEqual(paired[paired.index('-nic') + 1], 'none')
            self.assertIn('rootfstype=ext4 ro init=/sbin/init', paired[paired.index('-append') + 1])
            self.assertNotIn('-initrd', paired)

            mapper = PROGRAMS['command']('qemu', 'kernel', 'init.cpio', 'mapper', cpus, 'kvm')
            self.assertNotIn('-blockdev', mapper)
            self.assertEqual(mapper[mapper.index('-initrd') + 1], 'init.cpio')
            self.assertIn('rdinit=/init', mapper[mapper.index('-append') + 1])
            self.assertNotIn('quiet', mapper[mapper.index('-append') + 1])

    def test_linux_mapper_requires_exact_payload_and_pid1_exit(self):
        check = PROGRAMS['check_serial']
        check(LINUX_MAPPER, 'linux', 'mapper', 4)
        for serial in (LINUX_MAPPER.replace(MAPPER, MAPPER * 2),
                       LINUX_MAPPER.replace(b'4 CPUs', b'1 CPU'),
                       LINUX_MAPPER.replace(b'0x00000000', b'0x00000100'),
                       LINUX_MAPPER.replace(MAPPER, MAPPER.rstrip() + b'\n'),
                       LINUX + PROGRAMS['MAPPER_EXIT'] + b'\r\n' + MAPPER):
            with self.subTest(serial=serial), self.assertRaises(ValueError):
                check(serial, 'linux', 'mapper', 4)

    def test_keruba_mapper_requires_exact_architecture_entry_and_exit(self):
        check = PROGRAMS['check_serial']
        check(KERUBA_MAPPER, 'keruba', 'mapper', 1, entry=0x401000, archive_size=4096)
        for old, new in ((b'CPL3', b'EL0'), (b'0x401000', b'0x401001'),
                         (b'wait status 0', b'wait status 73'), (MAPPER, MAPPER * 2)):
            with self.subTest(old=old), self.assertRaises(PROGRAMS['X86_SMOKE']['SmokeError']):
                check(KERUBA_MAPPER.replace(old, new), 'keruba', 'mapper', 1, entry=0x401000, archive_size=4096)

    def test_pie_requires_read_only_root_and_rejects_command_echo(self):
        check = PROGRAMS['check_serial']
        cmdline = b'rootfstype=ext4 ro init=/sbin/init\r\n'
        shutdown = b'[ 2.34] reboot: Power down\r\n'
        check(LINUX + cmdline + PIE + shutdown, 'linux', 'probe', 4)
        for payload in (PIE + PIE, b'echo ' + PIE, PIE.replace(b'PROBE-STATUS=73', b'PROBE-STATUS=0')):
            with self.subTest(payload=payload), self.assertRaises(ValueError):
                check(LINUX + cmdline + payload + shutdown, 'linux', 'probe', 4)
        with self.assertRaises(ValueError):
            check(LINUX + cmdline.replace(b' ro ', b' rw ') + PIE + shutdown, 'linux', 'probe', 4)

    def test_keruba_pie_rejects_shutdown_error_even_with_exact_payload(self):
        check = PROGRAMS['check_serial']
        start = (b'Keruba x86_64 / PVH 0x1580\nKeruba root /dev/vda ext4 read_only=true\n'
                 b'Keruba CPL3 /sbin/init entry=0xc06c189 sp=0x3feffe90\n')
        end = b'Keruba power down\n'
        check(start + PIE + end, 'keruba', 'probe', 1)
        failed = b'Keruba disk shutdown errno 5, offline check required\n'
        with self.assertRaisesRegex(ValueError, 'Keruba disk shutdown errno 5'):
            check(start + PIE + failed + end, 'keruba', 'probe', 1)

    def test_pie_exits_only_after_a_second_prompt(self):
        start, exit_message = PROGRAMS['DRIVE']
        self.assertEqual(start[0], b':~# ')
        self.assertIn(b'echo PROBE-STATUS=$?', start[1])
        self.assertNotIn(b'exit', start[1])
        self.assertEqual(exit_message, (b':~# ', b'exit\n'))

    def test_review_rejects_changed_process_and_serial_input(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            (path / 'serial.bin').write_bytes(LINUX_MAPPER)
            (path / 'qemu-stderr.bin').write_bytes(b'')
            (path / 'stdin.bin').write_bytes(b'')
            argv = PROGRAMS['command']('qemu', 'kernel', 'init.cpio', 'mapper', 4, 'kvm')
            process = path / 'process.json'
            process.write_text(json.dumps({'argv': argv, 'status': 0}))
            record = PROGRAMS['inspect'](path, argv, 'mapper', 'linux', 4)
            self.assertEqual(record['serial.bin'], PROGRAMS['sha'](path / 'serial.bin'))
            process.write_text(json.dumps({'argv': argv, 'status': False}))
            with self.assertRaisesRegex(ValueError, 'QEMU status'):
                PROGRAMS['inspect'](path, argv, 'mapper', 'linux', 4)
            process.write_text(json.dumps({'argv': argv, 'status': 0}))
            (path / 'stdin.bin').write_bytes(b'exit\n')
            with self.assertRaisesRegex(ValueError, 'serial input'):
                PROGRAMS['inspect'](path, argv, 'mapper', 'linux', 4)


if __name__ == '__main__':
    unittest.main()
