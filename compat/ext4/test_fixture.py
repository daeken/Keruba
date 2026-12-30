"""Offline integration tests; run with python3 -m unittest discover -s compat/ext4."""
import hashlib
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest

import fixture


class FixtureTests(unittest.TestCase):
    def test_fixture_and_read_only_checker(self):
        scratch = Path('~/keruba-oracle').expanduser()
        scratch.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='ext4-test-', dir=scratch) as directory:
            directory = Path(directory)
            a, b, empty = (directory / name for name in ('a.img', 'b.img', 'empty.img'))
            digest = fixture.create(a)
            self.assertEqual(digest, fixture.create(b))
            self.assertEqual(a.read_bytes(), b.read_bytes())
            self.assertIn('Pass 5', fixture.check(a))
            sb = a.read_bytes()[1024:2048]
            self.assertEqual(struct.unpack_from('<II', sb), (256, 4096))
            self.assertEqual(struct.unpack_from('<I', sb, 24)[0], 2)
            self.assertEqual(struct.unpack_from('<I', sb, 32)[0], 32768)
            self.assertEqual(struct.unpack_from('<I', sb, 40)[0], 256)
            self.assertEqual(struct.unpack_from('<H', sb, 88)[0], 256)
            self.assertEqual(struct.unpack_from('<III', sb, 92), (0, 0x42, 0x63))
            # Run debugfs on another container-side copy and inspect real entries.
            script = '''cat > /tmp/image
for cmd in 'cat /hello' 'stat /hello' 'stat /hello-hardlink' 'stat /hello-link' 'stat /bin/busybox' 'stat /bin/sh' 'stat /sbin/init' 'cat /etc/fixture.conf'; do
  echo "CHECK:$cmd"
  debugfs -R "$cmd" /tmp/image 2>&1
done'''
            with a.open('rb') as source:
                result = subprocess.run(fixture._docker(script), stdin=source, capture_output=True, check=True, text=True)
            output = result.stdout
            self.assertIn(fixture.HELLO.decode(), output)
            self.assertIn('keruba=ext4\n', output)
            self.assertIn('Fast link dest: "hello"', output)
            self.assertIn('Fast link dest: "busybox"', output)
            self.assertIn('Fast link dest: "/bin/busybox"', output)
            self.assertNotIn('File not found', output)
            self.assertEqual(output.count('Links: 2'), 2)
            fixture.create(empty, size_mib=8, inodes=512, empty=True)
            self.assertIn('Pass 5', fixture.check(empty))
            # Destroy the superblock in a disposable image, and verify failed check
            # does not alter even a byte of the source image.
            with empty.open('r+b') as f:
                f.seek(1024)
                f.write(b'\0' * 1024)
            before = hashlib.sha256(empty.read_bytes()).digest()
            with self.assertRaises(RuntimeError):
                fixture.check(empty)
            self.assertEqual(hashlib.sha256(empty.read_bytes()).digest(), before)
            with self.assertRaises(FileExistsError):
                fixture.create(a, empty=True)

    def test_validation(self):
        for size in (7, 129):
            with self.assertRaises(ValueError):
                fixture.create('/unused', size_mib=size, empty=True)
        with self.assertRaises(ValueError):
            fixture.create('/unused', inodes=300, empty=True)


if __name__ == '__main__':
    unittest.main()
