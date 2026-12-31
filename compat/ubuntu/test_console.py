# SPDX-License-Identifier: MIT
from contextlib import redirect_stderr
import hashlib
import io
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import Mock, patch

CONSOLE = runpy.run_path(str(Path(__file__).with_name('console.py')))


class UbuntuConsole(unittest.TestCase):
    def test_restricted_direct_root_command(self):
        argv = CONSOLE['command']('/qemu', Path('/Image'), Path('/disk,root.img'), 4)
        self.assertNotIn('-initrd', argv)
        self.assertNotIn('-snapshot', argv)
        self.assertEqual(argv[argv.index('-netdev') + 1], 'user,id=net0,restrict=on,ipv6=off')
        self.assertIn('virtio-rng-device,rng=rng0', argv)
        self.assertEqual(argv[argv.index('-smp') + 1], '4')
        drive = json.loads(argv[argv.index('-blockdev') + 1])
        self.assertEqual(drive['file']['filename'], str(Path('/disk,root.img').resolve()))
        self.assertFalse(drive['read-only'])
        self.assertIn('root=/dev/vda', argv[argv.index('-append') + 1])

    def test_disposable_copy_keeps_source_unchanged(self):
        prepare = CONSOLE['prepare_disk']
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder) / 'pristine.img'
            source.write_bytes(b'ubuntu-base')
            good_pin = hashlib.sha256(source.read_bytes()).hexdigest()
            disk = Path(folder) / 'guest.img'
            with patch.dict(prepare.__globals__, BASE_SHA=good_pin):
                self.assertEqual(prepare(disk, source), good_pin)
            disk.write_bytes(b'guest data')
            self.assertEqual(source.read_bytes(), b'ubuntu-base')
            with self.assertRaisesRegex(ValueError, 'expected the pristine Ubuntu Base disk'):
                prepare(Path(folder) / 'bad.img', disk)

    def test_writable_console_passes_existing_disk_directly(self):
        main = CONSOLE['main']
        bridge = Mock(return_value=0)
        with tempfile.TemporaryDirectory() as folder:
            disk = Path(folder) / 'working.img'
            disk.write_bytes(b'prior guest changes')
            with patch.dict(main.__globals__, qemu_binary=lambda _: '/qemu',
                            keruba_image=lambda _: Path('/Image')), \
                    patch.dict(CONSOLE['DISK']['SHELL'], bridge=bridge), redirect_stderr(io.StringIO()):
                self.assertEqual(main(['--writable', str(disk), '--cpus', '1']), 0)
            args, kwargs = bridge.call_args
            drive = json.loads(args[0][args[0].index('-blockdev') + 1])
            self.assertEqual(drive['file']['filename'], str(disk.resolve()))
            self.assertEqual(kwargs['prompts'], (b'ubuntu# ',))


if __name__ == '__main__':
    unittest.main()
