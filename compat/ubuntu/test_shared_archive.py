# SPDX-License-Identifier: MIT
"""Replay compact ext4 handoff captures without booting a guest or opening a disk."""
import gzip
from hashlib import sha256
import json
from pathlib import Path
import runpy
import unittest
from unittest.mock import patch

COMPAT = Path(__file__).resolve().parents[1]
ARCHIVE = COMPAT / 'results/ext4-shared-2ed9379'
PROBE = runpy.run_path(str(COMPAT / 'ubuntu/shared_disk.py'))
PORTABLE = runpy.run_path(str(COMPAT / 'threads/record.py'))['portable_argv']
V1 = {
    'write': (b'mount-rw', b'aliases-and-io', b'private-and-fork', b'grow-with-mapped-header',
              b'sendfile-close-unlink', b'sync', b'unmount'),
    'read': (b'mount-rw', b'readback', b'unmount'),
}


def digest(raw):
    return sha256(raw).hexdigest()


class Ext4HandoffArchive(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.record = json.loads((ARCHIVE / 'manifest.json').read_bytes())
        cls.bundle = (ARCHIVE / 'consoles.json.gz').read_bytes()
        cls.logs = json.loads(gzip.decompress(cls.bundle))

    def test_both_directions_and_probes(self):
        self.assertEqual(digest(self.bundle), self.record['consoles_sha256'])
        for arch, x86 in (('arm64', False), ('x86_64', True)):
            first, second = (self.record['results'][f'{arch}-v{v}'] for v in (1, 2))
            self.assertEqual(first['kernels'], second['kernels'])
            self.assertNotEqual(first['initramfs_sha256'], second['initramfs_sha256'])
            for version, report in enumerate((first, second), 1):
                key = f'{arch}-v{version}'
                self.assertFalse(report['partial'])
                self.assertEqual(report['cpus'], [1, 4])
                self.assertEqual(report['kernels']['linux'], PROBE['linux_pin'](x86))
                self.assertEqual(report['accel'], 'kvm' if x86 else 'tcg')
                self.assertEqual(len(report['boots']), 8)
                self.assertEqual(len(self.logs[key]), 8)
                stages = V1 if version == 1 else PROBE['STAGES'].copy()
                with patch.dict(PROBE['STAGES'], stages):
                    items = iter(report['boots'])
                    for cpus in (1, 4):
                        for writer, reader in (('keruba', 'linux'), ('linux', 'keruba')):
                            before = report['pristine_sha256']
                            for phase, kernel in (('write', writer), ('read', reader)):
                                case = f'{cpus}cpu-{writer}-to-{reader}-{phase}'
                                boot = next(items)
                                self.assertEqual((boot['case'], boot['cpus'], boot['phase'], boot['system']),
                                                 (case, cpus, phase, kernel))
                                self.assertEqual(boot['before_sha256'], before)
                                if phase == 'write':
                                    self.assertNotEqual(boot['after_sha256'], before)
                                self.check_capture(self.logs[key][case], boot, x86, report['accel'])
                                before = boot['after_sha256']

    def check_capture(self, log, boot, x86, accel):
        self.assertEqual((log['qemu_status'], log['stderr_bytes']), (0, 0))
        raw = log['serial'].encode()
        self.assertEqual(digest(raw), log['serial_sha256'])
        self.assertEqual(boot['serial_sha256'], log['original_serial_sha256'])
        if boot['system'] == 'keruba':
            self.assertEqual(log['serial_sha256'], log['original_serial_sha256'])
        else:
            self.assertEqual(raw.count(b'(build identity redacted)'), 1)
        PROBE['check_serial'](raw, boot['system'], boot['cpus'], boot['phase'], x86=x86)
        machine = dict(qemu='$QEMU', origin='/capture', x86_64=x86, accel=accel)
        req = PROBE['launch'](machine, boot['system'], boot['cpus'], boot['case'], boot['before_sha256'])
        argv = PORTABLE(req['argv'])
        argv[argv.index('-initrd') + 1] = '$INITRD'
        self.assertEqual(log['argv'], argv)
        self.assertEqual(digest(log['e2fsck'].encode()), boot['e2fsck_sha256'])
        lines = log['e2fsck'].splitlines()
        self.assertEqual(lines[-1], boot['e2fsck'])
        self.assertEqual([line.split(':')[0] for line in lines[1:-1]], [f'Pass {i}' for i in range(1, 6)])

    def test_six_kernel_stops_and_one_interleaved_linux_line(self):
        seen = set()
        for item in self.record['initial']:
            raw = (ARCHIVE / item['serial']).read_bytes()
            self.assertEqual(digest(raw), item['serial_sha256'])
            self.assertIn(b'EXT4-SHARED-STAGE sendfile-close-unlink', raw)
            self.assertNotIn(b'-WRITE-PASS', raw)
            offset = int(item['stack_bottom'], 16) - int(item['fault_address'], 16)
            self.assertTrue(0 < offset <= 4096)
            self.assertIn(item['pc'].encode(), raw)
            self.assertIn(item['fault_address'].encode(), raw)
            with self.assertRaisesRegex(RuntimeError, 'kernel failure'):
                PROBE['check_serial'](raw, 'keruba', 1, 'write', x86=item['input_run'].startswith('x86'))
            seen.add((item['input_run'], item['revision'][:7]))
        self.assertEqual(seen, {(arch, rev) for arch in ('arm64-v1', 'x86_64-v1')
                                for rev in ('d05b126', '80cf0d9', '761deca')})
        bad = self.logs['rejected-serial']['serial'].encode()
        self.assertIn(b'EXT4-SHARED-STAGE mount-rw[', bad)
        with patch.dict(PROBE['STAGES'], V1), self.assertRaisesRegex(RuntimeError, 'incomplete probe'):
            PROBE['check_serial'](bad, 'linux', 1, 'write')


if __name__ == '__main__':
    unittest.main()
