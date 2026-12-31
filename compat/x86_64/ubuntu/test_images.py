# SPDX-License-Identifier: MIT
import hashlib
import os
from pathlib import Path
import runpy
import struct
import subprocess
import tarfile
import tempfile
import unittest

IMAGES = runpy.run_path(str(Path(__file__).with_name('images.py')))
TEST_IMAGES = os.environ.get('KERUBA_X86_UBUNTU_TEST_IMAGES')


def superblock(flags):
    block = bytearray(1024)
    struct.pack_into('<H', block, 0x38, 0xef53)
    struct.pack_into('<I', block, 0x160, flags)
    struct.pack_into('<I', block, 1020, IMAGES['_superblock_checksum'](block[:1020]))
    return block


class ImageNormalization(unittest.TestCase):
    def test_normalizes_hash_flags_and_checksum_in_backup_superblock(self):
        self.assertEqual(IMAGES['_superblock_checksum'](b'123456789'), 0x1cf96d7c)
        backup = 32768 * 4096
        unsigned = superblock(2)
        work = IMAGES['WORK']
        work.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=work) as folder:
            image = Path(folder) / 'root.img'
            with image.open('wb') as disk:
                disk.seek(1024)
                disk.write(unsigned)
                disk.seek(backup)
                disk.write(superblock(1))

            IMAGES['_normalize_directory_hash'](IMAGES['PROFILES']['base'], image)

            with image.open('rb') as disk:
                disk.seek(1024)
                self.assertEqual(disk.read(1024), unsigned)
                disk.seek(backup)
                self.assertEqual(disk.read(1024), unsigned)


@unittest.skipUnless(TEST_IMAGES, 'supply a directory of built x86-64 Ubuntu images')
class BuiltImages(unittest.TestCase):
    def test_all_profiles_match_pins_and_are_clean(self):
        for profile, config in IMAGES['PROFILES'].items():
            with self.subTest(profile=profile):
                image = Path(TEST_IMAGES) / f'{profile}.img'
                self.assertEqual(IMAGES['CLOUD']['sha'](image), config.disk_sha256)
                self.assertIn('Pass 5:', IMAGES['check'](profile, image))

    def test_console_preserves_ubuntu_base_and_systemd_files(self):
        image = (Path(TEST_IMAGES) / 'console.img').resolve()
        base_paths = ('usr/bin/bash', 'usr/lib/x86_64-linux-gnu/libc.so.6', 'var/lib/dpkg/status')
        systemd = 'usr/lib/systemd/systemd'
        script = '''
set -eu
for file in "$@"; do
    debugfs -R "dump /$file /stage/file" /image 2>/dev/null
    sha256sum /stage/file
    rm /stage/file
done
'''
        cloud = IMAGES['CLOUD']
        command = cloud['_container'](cloud['_bind'](image, '/image'), script, *base_paths, systemd,
                                      stage_mib=64, container=IMAGES['_container']())
        result = subprocess.run(command, capture_output=True, text=True, check=True)
        actual = [line.split()[0] for line in result.stdout.splitlines()]
        with tarfile.open(IMAGES['BASE_ARCHIVE'], mode='r:gz') as base:
            paths = {member.name.removeprefix('./'): member for member in base}
            expected = [hashlib.sha256(base.extractfile(paths[name]).read()).hexdigest()
                        for name in base_paths]
        with tarfile.open(IMAGES['CLOUD_ARCHIVE'], mode='r|xz') as server:
            entry = next(member for member in server if member.name == systemd)
            expected.append(hashlib.sha256(server.extractfile(entry).read()).hexdigest())
        self.assertEqual(actual, expected)


if __name__ == '__main__':
    unittest.main()
