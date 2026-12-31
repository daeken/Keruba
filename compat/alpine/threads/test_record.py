# SPDX-License-Identifier: MIT
"""Replay the archived Alpine captures and reject changes to their evidence."""

import json
from pathlib import Path
import runpy
import shutil
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent
RECORD = runpy.run_path(str(HERE / 'record.py'))
RUN = RECORD['RUN']
RESULT = RECORD['RESULT']
BOOTS = {boot.key: boot for boot in RECORD['roster']()}
BEFORE = BOOTS['before-arm-tcg-4']
AFTER = BOOTS['after-arm-tcg-4']


def serial(boot):
    return (RESULT / 'captures' / f'{boot.key}.serial.bin').read_bytes()


class ArchiveReview(unittest.TestCase):
    def test_replays_full_architecture_and_accelerator_matrix(self):
        self.assertEqual(RECORD['review'](RESULT), 16)
        self.assertEqual({role: sum(boot.role == role for boot in BOOTS.values())
                          for role in ('linux', 'before', 'after')},
                         {'linux': 6, 'before': 4, 'after': 6})
        for boot in BOOTS.values():
            observed, counters = RECORD['check_serial'](serial(boot), b'', 0, boot)
            wanted = [('03', 142, False)] if boot.role == 'before' else []
            self.assertEqual([row for row in observed if not row[2]], wanted)
            if boot.system == 'linux':
                self.assertIsNone(counters)
            else:
                self.assertEqual(counters['parked'], boot.cpus - 1)

    def test_only_pre_fix_broadcast_can_end_at_the_watchdog(self):
        raw = serial(BEFORE)
        for changed in (
            raw.replace(b'03 STEP 01', b'03 STEP 02'),
            raw.replace(b'Alarm clock', b'Watchdog'),
            raw.replace(b'Alarm clock', b'MUSL-THREAD 03 PASS condition-broadcast\r\nAlarm clock'),
            raw.replace(b'MUSL-THREADS end 03 142', b'MUSL-THREADS end 03 0'),
        ):
            with self.subTest(changed=changed), self.assertRaisesRegex(ValueError, 'case output or status'):
                RECORD['check_serial'](changed, b'', 0, BEFORE)
        for boot, wrong in ((BEFORE, AFTER), (AFTER, BEFORE)):
            with self.subTest(boot=boot.key), self.assertRaisesRegex(ValueError, 'case output or status'):
                RECORD['check_serial'](serial(boot), b'', 0, wrong)

    def test_qemu_status_cpu_identity_and_poweroff_are_checked(self):
        raw = serial(AFTER)
        for stderr, status in ((b'', False), (b'', 1), (b'QEMU failure', 0)):
            with self.subTest(stderr=stderr, status=status), self.assertRaisesRegex(ValueError, 'QEMU exit or stderr'):
                RECORD['check_serial'](raw, stderr, status, AFTER)
        for changed, message in (
            (raw.replace(b'Keruba SMP online=4', b'Keruba SMP online=2'), 'CPU count'),
            (raw.replace(b'Keruba SMP parked=3', b'Keruba SMP parked=1'), 'SMP shutdown'),
            (raw + b'not part of the shutdown\n', 'incomplete Keruba shutdown'),
        ):
            with self.subTest(message=message), self.assertRaisesRegex(ValueError, message):
                RECORD['check_serial'](changed, b'', 0, AFTER)

    def test_portable_launch_checks_all_options_and_pins(self):
        boot = BOOTS['after-x86-kvm-4']
        launch = RECORD['launch_for'](boot)
        self.assertEqual(RECORD['check_launch'](launch, boot), launch)
        argv = launch['argv']
        for option, value in (('-smp', '1'), ('-cpu', 'qemu64'), ('-accel', 'tcg'), ('-netdev', 'user,id=net0')):
            changed = argv.copy()
            changed[changed.index(option) + 1] = value
            with self.subTest(option=option), self.assertRaisesRegex(ValueError, 'QEMU command'):
                RUN['check_launch'](dict(launch, argv=changed))
        with self.assertRaisesRegex(ValueError, 'invalid Alpine QEMU command'):
            RUN['check_launch'](dict(launch, argv=argv[:argv.index('-kernel')]))
        for field in ('disk', 'kernel', 'qemu'):
            forged = dict(launch['sha256'], **{field: '0' * 64})
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, 'pinned profile'):
                RECORD['check_launch'](dict(launch, sha256=forged), boot)

    def test_review_rejects_corrupted_bytes_and_nonportable_launch(self):
        name = 'linux-arm-tcg-4'
        with TemporaryDirectory() as directory:
            out = Path(directory) / 'archive'
            shutil.copytree(RESULT, out)
            path = out / 'captures' / f'{name}.serial.bin'
            original = path.read_bytes()
            changed = original.replace(b'Quota mode: none', b'Quota mode: fake', 1)
            self.assertNotEqual(original, changed)
            path.write_bytes(changed)
            with self.assertRaisesRegex(ValueError, 'archive differs from replay'):
                RECORD['review'](out)
            path.write_bytes(original)
            index = out / 'manifest.json'
            report = json.loads(index.read_text())
            report['commands']['arm-tcg-4'][0] = '/host/path/to/qemu'
            index.write_text(RECORD['json_text'](report))
            with self.assertRaisesRegex(ValueError, 'archive differs from replay'):
                RECORD['review'](out)


if __name__ == '__main__':
    unittest.main()
