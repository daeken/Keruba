# SPDX-License-Identifier: MIT
import hashlib
import io
from pathlib import Path
import runpy
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

SERVER = runpy.run_path(str(Path(__file__).with_name('server.py')))
WORK = Path(__file__).resolve().parents[2] / 'target/integration'
EXECUTABLES = ('usr/lib/systemd/systemd', 'usr/lib/systemd/systemd-journald',
               'usr/lib/systemd/systemd-executor', 'usr/bin/dash', 'usr/bin/systemctl')


class ServerTests(unittest.TestCase):
    def test_unverified_download_is_never_published(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            with patch('urllib.request.urlopen', return_value=io.BytesIO(b'truncated')):
                with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
                    SERVER['fetch'](root / 'server.tar.xz')
            self.assertEqual(list(root.iterdir()), [])

    def test_bad_cache_and_existing_disk_are_untouched(self):
        with tempfile.TemporaryDirectory() as folder, patch('urllib.request.urlopen') as url, \
                patch('subprocess.run') as run:
            archive = Path(folder) / 'server.tar.xz'
            archive.write_bytes(b'bad cache')
            output = Path(folder) / 'server.img'
            with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
                SERVER['fetch'](archive)
            with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
                SERVER['create'](output, archive)
            self.assertFalse(output.exists())
            output.write_bytes(b'existing')
            with self.assertRaises(FileExistsError):
                SERVER['create'](output, archive)
            self.assertEqual(archive.read_bytes(), b'bad cache')
            self.assertEqual(output.read_bytes(), b'existing')
            run.assert_not_called()
            url.assert_not_called()

    @unittest.skipUnless(SERVER['ARCHIVE'].is_file(), 'needs cached Ubuntu Server archive')
    def test_offline_image_is_reproducible_and_preserves_ubuntu_executables(self):
        WORK.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=WORK) as folder, patch('urllib.request.urlopen') as url:
            self.assertEqual(SERVER['fetch'](), SERVER['SHA256'])
            image = Path(folder) / 'server.img'
            digest = SERVER['prepare_disk'](image)
            self.assertEqual(SERVER['create'](Path(folder) / 'second.img'), digest)
            self.assertEqual(image.stat().st_size, SERVER['SIZE_MIB'] << 20)
            with image.open('rb') as disk:
                check = hashlib.sha256()
                while chunk := disk.read(1 << 20):
                    check.update(chunk)
                self.assertEqual(check.hexdigest(), digest)

            extract = 'set -eu\ncat > image\n' + '\n'.join(
                f"debugfs -R 'dump /{name} file-{i}' image\nsha256sum file-{i}"
                for i, name in enumerate(EXECUTABLES))
            with image.open('rb') as disk:
                proc = subprocess.run(SERVER['EXT4']['tools'](extract), stdin=disk,
                                      capture_output=True, text=True, check=True)
            actual = [line.split()[0] for line in proc.stdout.splitlines()]
            expected = {}
            with tarfile.open(SERVER['ARCHIVE'], 'r|xz') as tar:
                for member in tar:
                    if member.name in EXECUTABLES:
                        expected[member.name] = hashlib.sha256(tar.extractfile(member).read()).hexdigest()
            self.assertEqual(actual, [expected[name] for name in EXECUTABLES])
            url.assert_not_called()


if __name__ == '__main__':
    unittest.main()
