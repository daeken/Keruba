# SPDX-License-Identifier: MIT
"""Check retained program observations without running the VMs."""
import hashlib
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

RUN = runpy.run_path(str(Path(__file__).with_name('programs.py')))
REF = RUN['REF']
MAPPING = (f'Linux version {REF.LINUX_VERSION} (test)\r\n'
           'smp: Brought up 1 node, 4 CPUs\r\n'
           'file-mmap-ok\r\n'
           'Attempted to kill init! exitcode=0x00000000\r\n').encode()


class ProgramReview(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        out = Path(tmp.name)
        self.path = out / 'mapper-4/linux'
        self.path.mkdir(parents=True)
        self.command = REF.qemu_command('qemu', out / 'linux.Image',
                                        self.path.parent / 'initramfs.cpio', cpus=4)

    def review(self, *, argv=None, serial=MAPPING, status=0, stderr=b''):
        process = {'argv': self.command if argv is None else argv, 'status': status}
        (self.path / 'process.json').write_text(json.dumps(process))
        (self.path / 'serial.bin').write_bytes(serial)
        (self.path / 'qemu-stderr.bin').write_bytes(stderr)
        with patch.dict(RUN['SMOKE'], executable=lambda name: 'qemu'):
            return RUN['verify_guest'](self.path, 'mapper', 'linux', 4)

    def test_command_and_completion(self):
        self.assertEqual(self.review(), hashlib.sha256(MAPPING).hexdigest())
        for kw in ({'argv': self.command[:-1]}, {'status': 1}, {'status': False},
                   {'status': None}, {'stderr': b'diagnostic'}):
            with self.subTest(**kw), self.assertRaises(ValueError):
                self.review(**kw)

    def test_expected_kernel_output_and_guest_status(self):
        for old, new in [(b'Linux version', b'other'), (b'4 CPUs', b'1 CPU'),
                         (b'file-mmap-ok\r\n', b'file-mmap-ok\n'),
                         (b'file-mmap-ok', b'file-mmap-ok\r\nfile-mmap-ok'),
                         (b'file-mmap-ok', b'file-mmap-error'),
                         (b'exitcode=0x00000000', b'exitcode=0x00000100')]:
            with self.subTest(old=old, new=new), self.assertRaises(ValueError):
                self.review(serial=MAPPING.replace(old, new))


if __name__ == '__main__':
    unittest.main()
