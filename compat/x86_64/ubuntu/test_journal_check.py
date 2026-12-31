# SPDX-License-Identifier: MIT
from argparse import Namespace
from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import Mock, patch

CHECK = runpy.run_path(str(Path(__file__).with_name('journal_check.py')))
SAMPLE = runpy.run_path(str(CHECK['ROOT'] / 'compat/ubuntu/test_journal_check.py'))
ARM = CHECK['ARM']
GLOBALS = CHECK['run'].__globals__


def option(argv, name):
    return argv[argv.index(name) + 1]


class UbuntuJournalAmd64(unittest.TestCase):
    def test_native_archive_discovers_the_device_then_mounts_a_readonly_disk(self):
        with tempfile.TemporaryDirectory() as tmp:
            busybox = Path(tmp) / 'busybox'
            busybox.write_bytes(b'x86 fixture')
            with patch.dict(ARM['EXT4']['X86'], BUSYBOX_SHA=CHECK['sha'](busybox)):
                fresh = ARM['initramfs'](busybox, x86=True)
                handoff = ARM['initramfs'](busybox, x86=True, handoff=True)
            for archive in (fresh, handoff):
                self.assertIn(b'bin/busybox\x00', archive)
                self.assertNotIn(b'dev/vda\x00', archive)
                self.assertLess(archive.index(b'mount -n -t devtmpfs'), archive.index(b'blockdev --getro /dev/vda'))
                self.assertIn(b'-o ro,noload,nodev,nosuid /dev/vda /mnt', archive)
                self.assertIn(b'mount -n -t tmpfs', archive)
                self.assertIn(b'/usr/bin/journalctl --no-pager "$@" --verify', archive)
            self.assertIn(b'system@*.journal', handoff)
            self.assertIn(b'--field=_BOOT_ID', handoff)
            self.assertNotIn(b'--field=_BOOT_ID', fresh)
            with self.assertRaisesRegex(ValueError, 'pinned x86-64 BusyBox digest'):
                ARM['initramfs'](busybox, x86=True)

    def test_q35_attaches_the_private_volume_readonly_with_no_network(self):
        disk = Path('/tmp/private,copy.img')
        argv = CHECK['command']('/qemu', '/kernel', '/initrd', disk, readonly=True)
        self.assertEqual(option(argv, '-machine'), 'pc-q35-9.2')
        self.assertEqual(option(argv, '-accel'), 'kvm')
        self.assertEqual(option(argv, '-smp'), '1')
        self.assertEqual(option(argv, '-nic'), 'none')
        self.assertEqual(option(argv, '-initrd'), '/initrd')
        self.assertIn('console=ttyS0,115200 rdinit=/init', option(argv, '-append'))
        self.assertNotIn('quiet', option(argv, '-append').split())
        block = json.loads(option(argv, '-blockdev'))
        self.assertEqual(block['file']['filename'], str(disk))
        self.assertTrue(block['read-only'] and block['file']['read-only'])

    def test_cloud_run_delegates_to_the_cloud_evidence_validator(self):
        cloud = Path('/evidence')
        input_records = [('1cpu-keruba', cloud / '1cpu-keruba/root.img', 'abc')]
        retained = Mock(return_value=(cloud, input_records))
        handoff = Path('/handoff')
        handoff_inputs = [('1cpu-linux-to-keruba', handoff / '1cpu-linux-to-keruba/root.img', 'abc',
                           SAMPLE['PREVIOUS'], SAMPLE['CURRENT'], b'Linux 6.12.121-keruba')]
        retained_handoff = Mock(return_value=(handoff, handoff_inputs))
        loader = Mock(return_value={'retained_journal_inputs': retained,
                                    'retained_handoff_inputs': retained_handoff})
        with patch.object(GLOBALS['runpy'], 'run_path', loader):
            cloud_args = Namespace(cloud_run=cloud, handoff_run=None)
            self.assertEqual(CHECK['sources'](cloud_args), (cloud, input_records))
            handoff_args = Namespace(cloud_run=None, handoff_run=handoff)
            self.assertEqual(CHECK['sources'](handoff_args), (handoff, handoff_inputs))
        retained.assert_called_once_with(cloud)
        retained_handoff.assert_called_once_with(handoff)
        self.assertEqual(Path(loader.call_args.args[0]).name, 'cloud_check.py')

    def test_direct_disk_and_handoff_runs_retain_and_review_verification(self):
        for handoff in (None, (SAMPLE['PREVIOUS'], SAMPLE['CURRENT'], 'Linux 6.12.121-keruba')):
            with self.subTest(handoff=handoff), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp).resolve()
                source, reference, busybox, qemu = (root / name for name in ('disk', 'bzImage', 'busybox', 'qemu'))
                for path in (source, reference, busybox, qemu):
                    path.write_bytes(path.name.encode())
                sha = CHECK['sha']
                args = Namespace(out=root / 'journal', review=False, cloud_run=None, handoff_run=None, disk=[source],
                                 linux_image=reference, busybox=busybox, qemu=str(qemu), timeout=30,
                                 probe='cloud', handoff=handoff)
                raw = (SAMPLE['handoff_transcript']() if handoff else
                       SAMPLE['transcript'](CHECK['PROBES']['cloud']))

                def boot(argv, timeout, case):
                    self.assertEqual(timeout, 30)
                    disk = case / 'journal.img'
                    self.assertFalse(disk.samefile(source))
                    self.assertEqual(sha(disk), sha(source))
                    self.assertEqual(argv, CHECK['command'](qemu, args.out / 'linux.bzImage',
                                                           args.out / 'verify.cpio', disk, readonly=True))
                    (case / 'serial.bin').write_bytes(raw)
                    (case / 'qemu-stderr.bin').write_bytes(b'')
                    return raw, b'', 0

                with (patch.dict(GLOBALS, LINUX_SHA=sha(reference)),
                      patch.dict(ARM['EXT4']['X86'], BUSYBOX_SHA=sha(busybox)),
                      patch.dict(CHECK['SMOKE'], executable=lambda name: name, boot=boot),
                      patch.dict(CHECK['BASE'], qemu_version=lambda _: 'QEMU emulator version 9.2.1'),
                      redirect_stdout(io.StringIO())):
                    CHECK['run'](args)
                    report = json.loads((args.out / 'result.json').read_text())
                    self.assertEqual(report['schema'], CHECK['SCHEMA'])
                    self.assertEqual(report['probe'], 'cloud')
                    record, = report['journals']
                    self.assertEqual(record['journal'], SAMPLE['PATH'].decode())
                    for field in ('before_sha256', 'source_after_sha256', 'verifier_after_sha256'):
                        self.assertEqual(record[field], sha(source))
                    if handoff:
                        self.assertEqual(record['rotated_journals'], [SAMPLE['ARCHIVE'].decode()])
                        self.assertEqual((record['previous_boot'], record['current_boot'], record['python']), handoff)

                    with patch.dict(CHECK['SMOKE'], boot=Mock(side_effect=AssertionError('review launched QEMU'))):
                        args.review = True
                        CHECK['run'](args)
                        (args.out / 'input-1/journal.img').write_bytes(b'changed copy')
                        with self.assertRaisesRegex(ValueError, 'disk digest changed during verification'):
                            CHECK['run'](args)

    def test_handoff_rejects_unknown_identities_and_duplicate_boot_ids(self):
        previous, current = SAMPLE['PREVIOUS'], SAMPLE['CURRENT']
        with self.assertRaisesRegex(ValueError, 'distinct handoff boot IDs'):
            CHECK['read_handoff'](previous, previous, 'Linux 6.12.121')
        with self.assertRaisesRegex(ValueError, 'unexpected handoff Python identity'):
            CHECK['read_handoff'](previous, current, 'Linux 6.12.120')


if __name__ == '__main__':
    unittest.main()
