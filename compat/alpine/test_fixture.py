# SPDX-License-Identifier: MIT
import hashlib
from pathlib import Path
import runpy
import subprocess
import tarfile
import tempfile
import unittest
from unittest import mock

F = runpy.run_path(str(Path(__file__).with_name('fixture.py')))
WORK = Path(__file__).resolve().parents[2] / 'target/alpine-fixtures'


class FixtureTests(unittest.TestCase):
    def setUp(self):
        WORK.mkdir(parents=True, exist_ok=True)
        self.tmp = tempfile.TemporaryDirectory(dir=WORK)
        self.addCleanup(self.tmp.cleanup)
        self.path = Path(self.tmp.name)

    def test_reject_bad_checksum_and_existing_fetch(self):
        archive = self.path / 'archive'
        archive.write_bytes(b'bad archive')
        with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
            F['create'](self.path / 'image', archive)
        self.assertFalse((self.path / 'image').exists())
        with mock.patch('urllib.request.urlopen') as urlopen:
            with self.assertRaises(FileExistsError):
                F['fetch'](archive)
            urlopen.assert_not_called()
        self.assertEqual(archive.read_bytes(), b'bad archive')

    def test_images_are_reproducible_and_preserve_content(self):
        archive = F['ARCHIVE']
        if not archive.exists():
            self.skipTest('pinned Alpine archive not present')
        a, b = self.path / 'a.img', self.path / 'b.img'
        digest = F['create'](a, archive)
        self.assertEqual(digest, F['create'](b, archive))
        self.assertEqual(a.read_bytes(), b.read_bytes())
        self.assertEqual(digest, hashlib.sha256(a.read_bytes()).hexdigest())
        with self.assertRaises(FileExistsError):
            F['create'](a, archive)
        self.assertEqual(digest, hashlib.sha256(a.read_bytes()).hexdigest())
        self.assertEqual(a.stat().st_size, 64 * 1024 * 1024)
        self.assertIn('Pass 5:', F['EXT4']['check'](a))
        with tarfile.open(archive, 'r:gz') as source:
            expected_db = source.extractfile('./lib/apk/db/installed').read()

        def debugfs(command):
            script = 'cat > image\ndebugfs -R "$1" image 2>/dev/null'
            with a.open('rb') as source:
                return subprocess.run(F['EXT4']['tools'](script, command), stdin=source,
                                      stdout=subprocess.PIPE, check=True).stdout

        self.assertEqual(debugfs('cat /etc/inittab'), F['INITTAB'])
        self.assertIn(b'::once:/bin/busybox poweroff -f\n', F['INITTAB'])
        self.assertEqual(debugfs('cat /lib/apk/db/installed'), expected_db)
        self.assertIn(b'Type: symlink', debugfs('stat /bin/sh'))
        self.assertIn(b'Mode:  0755', debugfs('stat /bin/busybox'))


if __name__ == '__main__':
    unittest.main()
