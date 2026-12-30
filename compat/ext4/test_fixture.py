"""Offline integration tests; run with python3 -m unittest discover -s compat/ext4."""
import hashlib
import io
import runpy
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
from unittest import mock
from types import SimpleNamespace

import fixture


class FixtureTests(unittest.TestCase):
    def test_fixture_and_read_only_checker(self):
        scratch = fixture.ROOT / 'target/integration'
        scratch.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='ext4-test-', dir=scratch) as directory:
            directory = Path(directory)
            a, b, empty = (directory / name for name in ('a.img', 'b.img', 'empty.img'))
            digest = fixture.create(a)
            self.assertEqual(digest, 'a5bd9044879a9d59808d0b088cdff9e145f6fcd2270bf6a7135c970c2f0b55ca')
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
            # A forced poweroff can leave a dirty root that e2fsck -fn
            # accepts with status zero. It is not a clean interoperability result.
            with b.open('r+b') as f:
                f.seek(1024 + 0x3a)
                f.write(b'\x00\x00')
            with self.assertRaisesRegex(RuntimeError, 'unclean ext4 image'):
                fixture.check(b)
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

    def test_boot_profile(self):
        scratch = fixture.ROOT / 'target/integration'
        scratch.mkdir(parents=True, exist_ok=True)
        shell = runpy.run_path(str(fixture.ROOT / 'scripts/linux_shell.py'))
        self.assertEqual(set(fixture.BOOT_APPLETS), set(shell['APPLETS']) | {'mount', 'umount', 'df'})
        with tempfile.TemporaryDirectory(prefix='ext4-boot-test-', dir=scratch) as directory:
            a, b = Path(directory) / 'a.img', Path(directory) / 'b.img'
            self.assertEqual(fixture.create(a, boot=True), fixture.create(b, boot=True))
            self.assertEqual(a.read_bytes(), b.read_bytes())
            self.assertIn('Pass 5', fixture.check(a))
            for name in ('inittab', 'profile'):
                script = f"cat > /tmp/image; debugfs -R 'cat /etc/{name}' /tmp/image"
                with a.open('rb') as source:
                    result = subprocess.run(fixture._docker(script), stdin=source, capture_output=True, check=True)
                self.assertEqual(result.stdout, (fixture.ROOT / 'compat/shell' / name).read_bytes())
            commands = '; '.join(f'debugfs -R \"stat /bin/{name}\" /tmp/image 2>/dev/null'
                                 for name in fixture.BOOT_APPLETS)
            script = 'cat > /tmp/image; ' + commands
            with a.open('rb') as source:
                result = subprocess.run(fixture._docker(script), stdin=source, capture_output=True, check=True)
            self.assertEqual(result.stdout.count(b'Fast link dest: "busybox"'), len(fixture.BOOT_APPLETS))
            script = "cat > /tmp/image; debugfs -R 'ls -p /dev' /tmp/image"
            with a.open('rb') as source:
                result = subprocess.run(fixture._docker(script), stdin=source, capture_output=True, check=True)
            names = {line.split('/')[5] for line in result.stdout.decode().splitlines() if line.startswith('/')}
            self.assertEqual(names, {'.', '..', 'pts'})
            with self.assertRaises(ValueError):
                fixture.create(Path(directory) / 'bad.img', empty=True, boot=True)

    def test_modern_profile(self):
        scratch = fixture.ROOT / 'target/integration'
        scratch.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='ext4-modern-test-', dir=scratch) as directory:
            a, b, large = (Path(directory) / name for name in ('a.img', 'b.img', 'large.img'))
            expected = 'f27d8c7c7ad9ebb4539e5037b23e9c9372da31f8144736dc9182f3bc93f746a0'
            self.assertEqual(fixture.create(a, boot=True, modern=True), expected)
            self.assertEqual(fixture.create(b, boot=True, modern=True), expected)
            self.assertEqual(a.read_bytes(), b.read_bytes())
            self.assertIn('Pass 5', fixture.check(a))
            sb = a.read_bytes()[1024:2048]
            self.assertEqual(struct.unpack_from('<II', sb), (256, 4096))
            self.assertEqual(struct.unpack_from('<III', sb, 92), (0x38, 0x2c2, 0x46b))
            self.assertEqual(struct.unpack_from('<H', sb, 254)[0], 64)
            self.assertEqual(struct.unpack_from('<I', sb, 0x248)[0], 21)
            fixture.create(large, inodes=4096, empty=True, modern=True)
            self.assertIn('Pass 5', fixture.check(large))
            sb = large.read_bytes()[1024:2048]
            self.assertEqual(struct.unpack_from('<I', sb)[0], 4096)
            self.assertEqual(struct.unpack_from('<I', sb, 0x248)[0], 261)
            with self.assertRaises(ValueError):
                fixture.create(Path(directory) / 'invalid.img', inodes=4096, empty=True)

    def test_journal_profile_and_recovery_flag(self):
        scratch = fixture.ROOT / 'target/integration'
        scratch.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='ext4-journal-test-', dir=scratch) as directory:
            a, b, large = (Path(directory) / name for name in ('a.img', 'b.img', 'large.img'))
            expected = '56a10a7e7ba7d3cfd423be87960d3d6dcb9a907cbfe0e5e4496cc91ae7afa598'
            self.assertEqual(fixture.create(a, boot=True, journal=True), expected)
            self.assertEqual(fixture.create(b, boot=True, journal=True), expected)
            self.assertEqual(a.read_bytes(), b.read_bytes())
            self.assertIn('Pass 5', fixture.check(a))
            sb = a.read_bytes()[1024:2048]
            self.assertEqual(struct.unpack_from('<III', sb, 92), (0x3c, 0x2c2, 0x46b))
            self.assertEqual(struct.unpack_from('<I', sb, 0xe0)[0], 8)
            self.assertEqual(struct.unpack_from('<I', sb, 0x248)[0], 1045)
            journal_superblock = a.read_bytes()[9 * 4096:10 * 4096]
            self.assertEqual(struct.unpack_from('>12I', journal_superblock),
                             (0xc03b3998, 4, 0, 4096, 1024, 1, 1, 0, 0, 0, 0, 0))
            self.assertEqual(fixture.create(large, boot=True, inodes=4096, journal=True),
                             '62d48ec55d5de2ddee52297ba5f547bc29847b5db1077e447a4f6c25eabd82c1')
            self.assertIn('Pass 5', fixture.check(large))
            sb = large.read_bytes()[1024:2048]
            self.assertEqual(struct.unpack_from('<I', sb)[0], 4096)
            self.assertEqual(struct.unpack_from('<I', sb, 0x248)[0], 1285)
            # Test that the incompat bit is decisive even when state is clean
            # and the checker process claims success with no extra diagnostics.
            with b.open('r+b') as source:
                source.seek(1024 + 0x60)
                bits = struct.unpack('<I', source.read(4))[0]
                source.seek(1024 + 0x60)
                source.write(struct.pack('<I', bits | 4))
            before = hashlib.sha256(b.read_bytes()).digest()
            output = ('e2fsck test\n' + ''.join(f'Pass {i}: ok\n' for i in range(1, 6))
                      + '/tmp/image: ok blocks\n').encode()
            with mock.patch.object(fixture.subprocess, 'run', return_value=SimpleNamespace(returncode=0, stdout=output)):
                with self.assertRaisesRegex(RuntimeError, 'journal recovery required'):
                    fixture.check(b)
            self.assertEqual(hashlib.sha256(b.read_bytes()).digest(), before)

    def test_group_geometry_validation(self):
        self.assertEqual(fixture._geometry(16, False, False, None), (32768, 1))
        self.assertEqual(fixture._geometry(16, True, False, 2048), (2048, 2))
        self.assertEqual(fixture._geometry(16, True, False, 1536), (1536, 3))
        self.assertEqual(fixture._geometry(16, False, True, 1024), (1024, 4))
        self.assertEqual(fixture._geometry(129, True, False, None), (32768, 2))
        self.assertEqual(fixture._geometry(384, False, True, None), (32768, 3))
        self.assertEqual(fixture._geometry(512, True, False, None), (32768, 4))
        for size, modern, journal, group in ((129, False, False, None), (513, True, False, None),
                                             (16, False, False, 2048), (16, True, False, 1025),
                                             (16, True, False, 1016), (16, True, False, 32776),
                                             (20, True, False, 1024), (16, True, False, True)):
            with self.subTest(size=size, modern=modern, journal=journal, group=group):
                with self.assertRaises(ValueError):
                    fixture._geometry(size, modern, journal, group)
        # Verify formatter geometry validation independently of external tools.
        image = bytearray(2048)
        struct.pack_into('<I', image, 1024 + 4, 4096)
        struct.pack_into('<I', image, 1024 + 0x18, 2)
        struct.pack_into('<I', image, 1024 + 0x20, 1024)
        struct.pack_into('<H', image, 1024 + 0x38, 0xef53)
        fixture._check_generated_geometry(io.BytesIO(image), 16, 1024, 4)
        with self.assertRaisesRegex(RuntimeError, 'geometry'):
            fixture._check_generated_geometry(io.BytesIO(image), 16, 2048, 2)
        struct.pack_into('<I', image, 1024 + 0x60, 0x80)
        struct.pack_into('<I', image, 1024 + 0x150, 1)
        with self.assertRaisesRegex(RuntimeError, 'geometry'):
            fixture._check_generated_geometry(io.BytesIO(image), 16, 1024, 4)

    def test_multigroup_images(self):
        scratch = fixture.ROOT / 'target/integration'
        scratch.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='ext4-groups-test-', dir=scratch) as directory:
            directory = Path(directory)
            cases = [
                ('modern-two.img', 2048, 2, dict(modern=True, inodes=512)),
                ('modern-three.img', 1536, 3, dict(modern=True, inodes=4096, empty=True)),
                ('journal-four.img', 1024, 4, dict(journal=True, inodes=4096, boot=True)),
            ]
            for filename, bpg, groups, options in cases:
                with self.subTest(image=filename):
                    image = directory / filename
                    digest = fixture.create(image, size_mib=16, blocks_per_group=bpg, **options)
                    if groups == 4:
                        self.assertEqual(digest, '259370cb9c6f52e35582ec936f32312ece02c87c253bb462fa4a00b10cab634d')
                    self.assertIn('Pass 5', fixture.check(image))
                    with image.open('rb') as source:
                        source.seek(1024)
                        sb = source.read(1024)
                        self.assertEqual(struct.unpack_from('<I', sb, 4)[0], 4096)
                        self.assertEqual(struct.unpack_from('<I', sb, 0x20)[0], bpg)
                        self.assertEqual(struct.unpack_from('<H', sb, 0xfe)[0], 64)
                        self.assertEqual(struct.unpack_from('<H', sb, 0x58)[0], 256)
                        ipg = struct.unpack_from('<I', sb, 0x28)[0]
                        self.assertEqual(struct.unpack_from('<I', sb)[0], ipg * groups)
                        self.assertEqual(struct.unpack_from('<III', sb, 0x5c),
                                         (0x3c if options.get('journal') else 0x38, 0x2c2, 0x46b))
                        source.seek(4096)
                        descriptors = source.read(groups * 64)
                    total_free_blocks = total_free_inodes = 0
                    for group in range(groups):
                        desc = descriptors[group * 64:(group + 1) * 64]
                        for lo, hi in ((0, 32), (4, 36), (8, 40)):
                            block = struct.unpack_from('<I', desc, lo)[0] | struct.unpack_from('<I', desc, hi)[0] << 32
                            self.assertLess(block, 4096)
                        total_free_blocks += struct.unpack_from('<H', desc, 12)[0] | struct.unpack_from('<H', desc, 44)[0] << 16
                        total_free_inodes += struct.unpack_from('<H', desc, 14)[0] | struct.unpack_from('<H', desc, 46)[0] << 16
                    self.assertEqual(total_free_blocks, struct.unpack_from('<I', sb, 12)[0])
                    self.assertEqual(total_free_inodes, struct.unpack_from('<I', sb, 16)[0])
                    if groups == 4:
                        self.assertEqual(struct.unpack_from('<H', sb, 0xce)[0], 63)
                        self.assertEqual([struct.unpack_from('<I', descriptors, i * 64 + 8)[0]
                                          for i in range(4)], [73, 137, 201, 265])

    def test_validation(self):
        for size in (7, 129):
            with self.assertRaises(ValueError):
                fixture.create('/unused', size_mib=size, empty=True)
        with self.assertRaises(ValueError):
            fixture.create('/unused', inodes=300, empty=True)


if __name__ == '__main__':
    unittest.main()
