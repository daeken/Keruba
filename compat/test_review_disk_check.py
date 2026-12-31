#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Small synthetic checks for review-disk-check.py. Needs no guest inputs."""
from collections import Counter
from pathlib import Path
import runpy
import shlex
import struct
import tempfile
import unittest

REVIEW = runpy.run_path(str(Path(__file__).with_name('review-disk-check.py')))
GATE = REVIEW['GATE']
BOOT = REVIEW['Boot']
GOOD = b'ROOT-TEST-PASS\r\nROOT-STATUS:0\r\nKeruba power down\n'
DISK_ERROR = b'Keruba disk shutdown errno 28, offline check required\n'
REPORT = 'e2fsck 1.47.0\n' + ''.join(f'Pass {n}: checked\n' for n in range(1, 6)) + '/tmp/image: 2 blocks\n'


class DiskReviewTests(unittest.TestCase):
    def test_complete_plan(self):
        steps = GATE['plan'](GATE['PROFILES'], 4, build=True)
        counts = Counter()
        for step in steps:
            if '--kernel' not in step.get('command', []):
                continue
            suite = step['name'].rsplit('-', 1)[1]
            boots = list(REVIEW['expected_boots'](suite, 4))
            self.assertEqual(len(boots), len({b.label for b in boots}))
            counts.update(b.guest for b in boots)
            counts['forced'] += sum(b.label.endswith('forced') for b in boots)
        self.assertEqual(counts, {'linux': 94, 'keruba': 100, 'forced': 4})

    def test_serial_markers_and_shutdown(self):
        boot = BOOT('example', 'keruba', 'disk.img')
        check = REVIEW['check_serial']
        check(GOOD, boot, 'root')
        for data in (GOOD + GOOD, b'Kernel panic\n' + GOOD, GOOD.split(b'Keruba')[0],
                     GOOD.replace(b'STATUS:0', b'STATUS:1'), GOOD.replace(b'Keruba', b'Linux')):
            with self.assertRaises(ValueError):
                check(data, boot, 'root')
        with self.assertRaises(ValueError):
            check(GOOD, boot, 'fileio')
        check(b'fileio-ok\n' + GOOD, boot, 'fileio')
        check(b'publish-ok\n' + GOOD, boot, 'publish')
        with self.assertRaises(ValueError):
            check(b'fileio-ok\n' + GOOD, boot, 'publish')
        interop = b"+ trap 'echo INTEROP-FAIL' EXIT\nINTEROP-PASS\nKeruba power down\n"
        check(interop, boot, 'interop')
        with self.assertRaises(ValueError):
            check(b'INTEROP-FAIL\n' + interop, boot, 'interop')
        linux = BOOT('recovered', 'linux', 'disk.img', replay=True)
        readback = GOOD.replace(b'Keruba power down', b'[1.0] reboot: Power down')
        with self.assertRaises(ValueError):
            check(readback, linux, 'recovery')
        check(b'EXT4-fs: recovery complete\n' + readback, linux, 'recovery')

    def test_disk_shutdown_failure_invalidates_otherwise_clean_boots(self):
        boot = BOOT('boot-3', 'keruba', 'disk.img', readonly=True)
        for suite, clean in (('root', GOOD), ('interop', b'INTEROP-PASS\r\nKeruba power down\n')):
            REVIEW['check_serial'](clean, boot, suite)
            bad = clean.replace(b'Keruba power down', DISK_ERROR + b'Keruba power down')
            with self.subTest(suite=suite), self.assertRaisesRegex(ValueError, 'Keruba disk shutdown errno 28'):
                REVIEW['check_serial'](bad, boot, suite)

    def test_publication_inode_identity(self):
        read = REVIEW['publication_inode']
        old = b'PUBLICATION-prior-50\r\n'
        new = b'PUBLICATION-next-60\n'
        self.assertEqual(read(old, False), 50)
        self.assertEqual(read(new, True), 60)
        for data in (old, new + new, old + new, b'PUBLICATION-next-2\n', b'echo ' + new):
            with self.assertRaises(ValueError):
                read(data, True)

    def test_applet_boot_sequence(self):
        boots = list(REVIEW['expected_boots']('applets', 4))
        self.assertEqual([b.guest for b in boots], ['keruba', 'linux', 'keruba', 'linux'])
        self.assertTrue(all(b.root for b in boots))
        self.assertEqual([b.readonly for b in boots], [False, False, False, True])
        REVIEW['check_serial'](b'applets-ok-402\n' + GOOD, boots[0], 'applets')
        with self.assertRaises(ValueError):
            REVIEW['check_serial'](b'applets-ok-401\n' + GOOD, boots[0], 'applets')

    def test_held_interruption(self):
        boot = BOOT('forced', 'keruba', 'forced.img')
        check = REVIEW['check_serial']
        data = b'HELD-INODES:102:103\r\nHELD-CRASH-READY\r\n'
        check(data, boot, 'held')
        for bad in (data[:-2], data + GOOD, GOOD, data + data, b'Kernel panic\n' + data, DISK_ERROR + data):
            with self.assertRaises(ValueError):
                check(bad, boot, 'held')

    def test_cache_workload(self):
        boot = BOOT('boot-1', 'keruba', 'root.img')
        check = REVIEW['check_serial']
        reads = b'read-a read-renamed read-c read-d read-d read-c read-renamed read-a'
        writes = b'write-e write-f write-g write-h'
        serial = b'\r\n'.join(reads.split() + writes.split()) + b'\r\n' + GOOD
        check(serial, boot, 'cache')
        for bad in (serial.replace(b'write-h', b''), serial.replace(b'read-a', b'read-b'), GOOD):
            with self.assertRaises(ValueError):
                check(bad, boot, 'cache')

    def test_native_results(self):
        first = ('test a ... ok\ntest b ... ignored, needs a fixture\n'
                 'test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out;\n')
        second = ('test c ... ok\n'
                  'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n')
        self.assertEqual(REVIEW['review_native'](first + second), {'passed': 2, 'ignored': 1})
        for bad in (first, first + second + second, first.replace('1 passed', '2 passed') + second,
                    first + second.replace('0 filtered', '1 filtered')):
            with self.assertRaises(ValueError):
                REVIEW['review_native'](bad)

    def test_fixture_coverage(self):
        ignore = 'test a ... ignored, needs a fixture\ntest b ... ignored\n'
        a = ('test a ... ok\n'
             'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out;\n')
        b = a.replace('test a ', 'test b ')
        check = REVIEW['review_fixture_tests']
        self.assertEqual(check(ignore, [a, a, b]), {'a': 2, 'b': 1})
        for logs in ([a], [a, b.replace('test b ', 'test c ')], [a, b + b],
                     [a, b.replace('1 passed', '2 passed')], [a, b.replace('0 failed', '1 failed')]):
            with self.assertRaises(ValueError):
                check(ignore, logs)

    def test_offline_reports(self):
        check = REVIEW['check_fsck']
        check(REPORT)
        for text in (REPORT + 'unexpected changes\n', REPORT.replace('Pass 2', 'Pass 1'),
                     REPORT.replace('e2fsck', 'skipped'), 'journal recovery required\n'):
            with self.assertRaises(ValueError):
                check(text)

    def test_only_fixtures_use_a_fixed_clock(self):
        args = ('qemu', 'Image', 'init.cpio', 'disk.img')
        driver = REVIEW['DRIVER']
        normal = driver['qemu_command'](*args)
        self.assertNotIn('-rtc', normal)
        tested = driver['fixture_command'](*args)
        self.assertEqual(tested, normal + ['-rtc', 'base=2025-01-01T00:00:00,clock=vm'])

    def test_reconstruct_command_from_captured_boot(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            directory = base / 'classic-root'
            directory.mkdir()
            boot = BOOT('boot-3', 'keruba', 'root.img', readonly=True)
            record = directory / boot.label
            disk = directory / boot.disk
            disk.touch()
            command = REVIEW['DRIVER']['fixture_command'](
                '/tools/qemu', base / 'kernel.Image', None, disk, cpus=4, readonly=True, root=True)
            cmd = record.with_suffix('.command.txt')
            cmd.write_text(shlex.join(map(str, command)))
            record.with_suffix('.serial.log').write_bytes(GOOD)
            record.with_suffix('.stderr.log').touch()
            record.with_suffix('.e2fsck.log').write_text(REPORT)
            check = REVIEW['review_boot']
            origins = set()
            self.assertEqual(check(directory, 'root', boot, 4, origins), 'clean')
            original = cmd.read_text()
            for change in (original.replace('-smp 4', '-smp 2'),
                           original.replace('root.img', 'other.img'),
                           original.replace('kernel.Image', 'linux.Image'),
                           original.replace('true', 'false'),
                           original.replace('/tools/qemu', '/other/qemu')):
                self.assertNotEqual(change, original)
                cmd.write_text(change)
                with self.assertRaises(ValueError):
                    check(directory, 'root', boot, 4, origins.copy())

    def test_fixture_suite(self):
        text = ('test_a (test_fixture.FixtureTests.test_a) ... ok\n'
                'test_b (test_fixture.FixtureTests.test_b) ... ok\nRan 2 tests in 10.1s\n\nOK\n')
        self.assertEqual(REVIEW['review_fixture_suite'](text), 2)
        for bad in (text + text, text.replace('test_b', 'test_a'), text.replace('2 tests', '3 tests'),
                    text.replace('OK', 'FAILED'), text.replace('... ok', '... skipped')):
            with self.assertRaises(ValueError):
                REVIEW['review_fixture_suite'](bad)

    def test_disk_format_and_checkpoint(self):
        with tempfile.TemporaryDirectory() as tmp:
            image = Path(tmp) / 'disk.img'
            sb = bytearray(1024)
            struct.pack_into('<II', sb, 0, 4096, 4096)
            struct.pack_into('<III', sb, 24, 2, 2, 32768)
            struct.pack_into('<H', sb, 56, 0xef53)
            struct.pack_into('<H', sb, 88, 256)
            struct.pack_into('<III', sb, 92, 0x3c, 0x2c6, 0x46b)
            with image.open('wb') as f:
                f.seek(1024)
                f.write(sb)
                f.truncate(16 * 1024**2)
            check = REVIEW['review_volume']
            self.assertEqual(check(image, 'journal-recovery', True)['inodes'], 4096)
            for name, dirty in [('journal-recovery', False), ('classic-root', False),
                                ('journal-group-recovery', True), ('modern-root', True)]:
                with self.assertRaises(ValueError):
                    check(image, name, dirty)

    def test_orphan_counts_use_the_single_group(self):
        with tempfile.TemporaryDirectory() as tmp:
            image = Path(tmp) / 'forced.img'
            data = bytearray(8192)
            struct.pack_into('<I', data, 1024 + 4, 4096)
            struct.pack_into('<I', data, 1024 + 32, 32768)
            struct.pack_into('<II', data, 1024 + 12, 2472, 3996)
            struct.pack_into('<HH', data, 4096 + 12, 2469, 3993)
            image.write_bytes(data)
            self.assertEqual(REVIEW['orphan_counts'](image), (2469, 3993))
            struct.pack_into('<I', data, 1024 + 32, 1024)
            image.write_bytes(data)
            with self.assertRaises(ValueError):
                REVIEW['orphan_counts'](image)

    def test_readonly_remount_matches_base(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            for name in ('remount-base', 'linux-3-drive-ro', 'keruba-3-drive-ro'):
                (path / f'{name}.img').write_bytes(b'initial')
            REVIEW['review_effects'](path, 'remount', 0, 3)
            (path / 'keruba-3-drive-ro.img').write_bytes(b'changed')
            with self.assertRaises(ValueError):
                REVIEW['review_effects'](path, 'remount', 0, 3)

    def test_final_disk_matches_readonly_hash(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            disk = path / 'root.img'
            disk.write_bytes(b'original')
            for phase in (2, 3):
                (path / f'boot-{phase}.sha256').write_text(REVIEW['SHA'](disk))
            REVIEW['review_effects'](path, 'root', 0)
            disk.write_bytes(b'changed')
            with self.assertRaises(ValueError):
                REVIEW['review_effects'](path, 'root', 0)


if __name__ == '__main__':
    unittest.main()
