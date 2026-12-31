# SPDX-License-Identifier: MIT
import hashlib
from pathlib import Path
import runpy
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

BASE = runpy.run_path(str(Path(__file__).with_name('base.py')))
WORK = Path(__file__).resolve().parents[2] / 'target/integration'
PACKAGE_FILES = ('usr/bin/bash', 'usr/bin/dash', 'usr/lib/aarch64-linux-gnu/libc.so.6',
                 'var/lib/dpkg/status')


class UbuntuBase(unittest.TestCase):
    def test_corrupt_cache_is_not_used_or_replaced(self):
        with tempfile.TemporaryDirectory() as folder, patch('urllib.request.urlopen') as url, \
                patch('subprocess.run') as run:
            archive = Path(folder) / BASE['ARCHIVE'].name
            archive.write_bytes(b'unexpected')
            output = Path(folder) / 'root.img'
            with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
                BASE['fetch'](archive)
            with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
                BASE['create'](output, archive)
            url.assert_not_called()
            run.assert_not_called()
            self.assertEqual(archive.read_bytes(), b'unexpected')
            self.assertFalse(output.exists())

    def test_existing_output_is_untouched(self):
        with tempfile.TemporaryDirectory() as folder, patch('subprocess.run') as run:
            output = Path(folder) / 'root.img'
            output.write_bytes(b'existing')
            with self.assertRaises(FileExistsError):
                BASE['create'](output, Path(folder) / 'absent.tar.gz')
            self.assertEqual(output.read_bytes(), b'existing')
            run.assert_not_called()

    def test_reproducible_offline_disk_preserves_package_files(self):
        if not BASE['ARCHIVE'].is_file() or not BASE['BUSYBOX'].is_file():
            self.skipTest('requires the Ubuntu Base archive and the pinned AArch64 BusyBox')
        WORK.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=WORK) as folder, patch('urllib.request.urlopen') as url:
            image = Path(folder) / 'root.img'
            other = Path(folder) / 'repeat.img'
            self.assertEqual(BASE['fetch'](), BASE['SHA256'])
            digest = BASE['create'](image)
            self.assertEqual(BASE['create'](other), digest)
            self.assertEqual(image.stat().st_size, 256 << 20)
            with image.open('rb') as raw:
                check = hashlib.sha256()
                while chunk := raw.read(1 << 20):
                    check.update(chunk)
                self.assertEqual(check.hexdigest(), digest)
            url.assert_not_called()

            extract = 'set -eu\ncat > image\n' + '\n'.join(
                f"debugfs -R 'dump /{name} file-{index}' image\nsha256sum file-{index}"
                for index, name in enumerate(PACKAGE_FILES))
            with image.open('rb') as raw:
                result = subprocess.run(BASE['EXT4']['tools'](extract), stdin=raw,
                                        capture_output=True, text=True, check=True)
            actual = [line.split()[0] for line in result.stdout.splitlines()]
            with tarfile.open(BASE['ARCHIVE']) as archive:
                expected = [hashlib.sha256(archive.extractfile(name).read()).hexdigest()
                            for name in PACKAGE_FILES]
            self.assertEqual(actual, expected)


if __name__ == '__main__':
    unittest.main()
