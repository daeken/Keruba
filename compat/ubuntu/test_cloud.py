# SPDX-License-Identifier: MIT
import csv
import hashlib
import json
import os
from pathlib import Path
import runpy
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch

CLOUD = runpy.run_path(str(Path(__file__).with_name('cloud.py')))
WORK = Path(__file__).resolve().parents[2] / 'target/integration'


def superblock(*, dirty=False):
    data = bytearray(2048)
    struct.pack_into('<IIIIIII', data, 1024, CLOUD['INODES'], 524288, 0, 0, 0, 0, 2)
    struct.pack_into('<I', data, 1024 + 0x20, CLOUD['BLOCKS_PER_GROUP'])
    struct.pack_into('<HH', data, 1024 + 0x38, 0xef53, 1)
    struct.pack_into('<II', data, 1024 + 0x5c, 4, 0x84 if dirty else 0x80)
    return data


class UbuntuCloud(unittest.TestCase):
    def setUp(self):
        environment = patch.dict(os.environ)
        environment.start()
        self.addCleanup(environment.stop)
        WORK.mkdir(parents=True, exist_ok=True)
        folder = tempfile.TemporaryDirectory(dir=WORK)
        self.addCleanup(folder.cleanup)
        self.work = Path(folder.name)

    def test_bad_archive_and_existing_output_are_untouched(self):
        source = self.work / 'archive.tar.xz'
        source.write_bytes(b'wrong archive')
        output = self.work / 'root.img'
        with patch('subprocess.Popen') as formatter, patch('urllib.request.urlopen') as url:
            with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
                CLOUD['create'](output, source)
            self.assertFalse(output.exists())
            self.assertEqual(source.read_bytes(), b'wrong archive')
            output.write_bytes(b'keep this image')
            with self.assertRaises(FileExistsError):
                CLOUD['create'](output, source)
            self.assertEqual(output.read_bytes(), b'keep this image')
            formatter.assert_not_called()
            url.assert_not_called()

    def test_checker_binds_the_image_read_only_without_copying_it(self):
        os.environ.pop('KERUBA_UBUNTU_FSCK', None)
        image = self.work / 'root,cloud.img'
        image.write_bytes(superblock())
        report = (b'e2fsck 1.47.0\n' + b''.join(f'Pass {n}: test\n'.encode() for n in range(1, 6))
                  + b'cloudimg-rootfs: 54629/65536 files, 313650/524288 blocks\n')
        with patch('subprocess.run', return_value=subprocess.CompletedProcess([], 0, report)) as run:
            self.assertEqual(CLOUD['check'](image), report.decode())
            command = run.call_args.args[0]
            bind, = csv.reader([command[command.index('--mount') + 1]])
            self.assertEqual(bind, ['type=bind', f'src={image.resolve()}', 'dst=/image', 'readonly'])
            self.assertIn('--read-only', command)
            self.assertIn('LC_ALL=C e2fsck -fn /image', command)
            self.assertNotIn('--tmpfs', command)
            self.assertNotIn('stdin', run.call_args.kwargs)
            self.assertEqual(image.read_bytes(), superblock())

    def test_native_checker_requires_all_five_passes_and_a_clean_exit(self):
        image = self.work / 'cloud root.img'
        image.write_bytes(superblock())
        passes = [f'Pass {n}: checked\n'.encode() for n in range(1, 6)]
        report = b'e2fsck 1.47.4\n' + b''.join(passes) + b'cloudimg-rootfs: 1/65536 files, 3/524288 blocks\n'
        os.environ['KERUBA_UBUNTU_FSCK'] = 'native'
        with patch('subprocess.run', return_value=subprocess.CompletedProcess([], 0, report)) as run:
            self.assertEqual(CLOUD['check'](image), report.decode())
            self.assertEqual(run.call_args.args[0], ['e2fsck', '-fn', str(image.resolve())])
            self.assertEqual(run.call_args.kwargs['env']['LC_ALL'], 'C')
            for code, output in ((1, report), (0, report.replace(passes[2], b''))):
                run.return_value = subprocess.CompletedProcess([], code, output)
                with self.assertRaisesRegex(RuntimeError, 'e2fsck failed'):
                    CLOUD['check'](image)
            self.assertEqual(run.call_count, 3)

    def test_invalid_checker_fails_before_starting_a_process(self):
        os.environ['KERUBA_UBUNTU_FSCK'] = 'other'
        with patch('subprocess.run') as run, self.assertRaisesRegex(ValueError, 'KERUBA_UBUNTU_FSCK'):
            CLOUD['check'](self.work / 'disk')
        run.assert_not_called()

    def test_zero_exit_from_the_interrupted_disk_still_requires_clean_output(self):
        root = Path(__file__).resolve().parents[1] / 'results/thread-mount-rejected-20270101'
        images = json.loads((root / 'interrupted-disks.json').read_bytes())['images']
        image = self.work / 'checked.img'
        # The recovery flag has cleared. Only the checker output shows the
        # remaining free-space mismatches on this particular Linux image.
        image.write_bytes(superblock())
        for native in (True, False):
            for key, stage, ok in [('base', 'readonly', True), ('g8b-a', 'after_check', True),
                                   ('g9-a', 'after_check', True), ('g11-a', 'after_check', False),
                                   ('g11-a-repair', 'verify', True)]:
                record = images[key][stage]
                self.assertEqual(record['exit'], 0)
                outcome = subprocess.CompletedProcess([], record['exit'], record['output'].encode())
                with self.subTest(key=key, native=native), patch('subprocess.run', return_value=outcome):
                    if ok:
                        self.assertEqual(CLOUD['check'](image, native=native), record['output'])
                    else:
                        with self.assertRaisesRegex(RuntimeError, 'Free blocks count wrong'):
                            CLOUD['check'](image, native=native)

    def test_checker_rejects_dirty_journal_before_launch(self):
        image = self.work / 'dirty.img'
        image.write_bytes(superblock(dirty=True))
        with patch('subprocess.run') as run:
            with self.assertRaisesRegex(RuntimeError, 'journal recovery'):
                CLOUD['check'](image)
            run.assert_not_called()

    def test_private_copy_is_pinned_and_source_is_independent(self):
        source, copy, bad = (self.work / name for name in ('source', 'copy', 'bad'))
        pin = bytes(1 << 20)
        source.write_bytes(pin)
        digest = hashlib.sha256(pin).hexdigest()
        with patch.dict(CLOUD['prepare_disk'].__globals__, SIZE_MIB=1, DISK_SHA=digest):
            self.assertEqual(CLOUD['prepare_disk'](copy, source), digest)
            self.assertNotEqual(copy.stat().st_ino, source.stat().st_ino)
            with copy.open('r+b') as modified:
                modified.write(b'x')
            self.assertEqual(CLOUD['sha'](source), digest)
            with self.assertRaisesRegex(ValueError, 'expected the pristine Ubuntu cloud root disk'):
                CLOUD['prepare_disk'](bad, copy)
        self.assertFalse(bad.exists())

    def test_acl_conversion_preserves_permissions_and_named_ids(self):
        acl = struct.pack('<IHHIHHIHHI', 2, 1, 7, 0xffffffff, 8, 5, 4, 32, 5, 0xffffffff)
        self.assertEqual(CLOUD['_canonical_acl'](acl),
                         struct.pack('<IHHIHHIHHI', 2, 1, 7, 0, 8, 5, 4, 32, 5, 0))

    @unittest.skipUnless(os.environ.get('KERUBA_CLOUD_TEST_IMAGE'), 'supply a built cloud image to check')
    def test_built_image_matches_pin_and_is_clean(self):
        image = Path(os.environ['KERUBA_CLOUD_TEST_IMAGE'])
        self.assertEqual(image.stat().st_size, CLOUD['SIZE_MIB'] << 20)
        self.assertEqual(CLOUD['sha'](image), CLOUD['DISK_SHA'])
        self.assertIn('54629/65536 files', CLOUD['check'](image))


if __name__ == '__main__':
    unittest.main()
