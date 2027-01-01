# SPDX-License-Identifier: MIT
"""Exercise pinned q35 launches and verify the retained Server record without a guest."""
from dataclasses import replace
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
X = runpy.run_path(str(HERE / 'cloud_check.py'))
SAMPLE = runpy.run_path(str(HERE.parents[1] / 'ubuntu/test_cloud_handoff.py'))
BASE, IMAGES, CHECK, HANDOFF, BOOT = (X[name] for name in ('BASE', 'IMAGES', 'CHECK', 'HANDOFF', 'BOOT'))
PLATFORM = X['NATIVE']


def transcript(system, cpus, exchange=False):
    if exchange:
        raw = SAMPLE['transcript'](system, cpus)
    else:
        raw = SAMPLE['SAMPLES']['CLOUD_SAMPLE'](system, cpus, True)
    return (raw.replace(b'Keruba EL0', b'Keruba x86_64 / PVH 0x21e0\nKeruba CPL3')
            .replace(b'aarch64', b'x86_64').replace(b'package-arch=arm64', b'package-arch=amd64')
            .replace(b'packages=614', b'packages=623').replace(b'shared=33163072', b'shared=33117904'))


class NativeServer(unittest.TestCase):
    def test_local_q35_disk_and_console_profiles(self):
        for profile in ['base', 'server', 'console', 'cloud']:
            command = BOOT['command'](profile, 'qemu', 'kernel', Path('root.img'), 4)
            bootargs = command[command.index('-append') + 1]
            self.assertIn('pc-q35-9.2', command)
            self.assertIn('kvm', command)
            self.assertIn('console=ttyS0,115200', bootargs)
            self.assertIn('init=/sbin/init', bootargs)
            self.assertNotIn('quiet', bootargs)
            self.assertEqual('systemd.show_status=yes' in bootargs, profile != 'base')
            self.assertEqual('cloud-init=disabled' in bootargs, profile == 'cloud')
            self.assertEqual('systemd.mask=ssh.socket' in bootargs, profile == 'cloud')
            self.assertIn('restrict=on', command[command.index('-netdev') + 1])
            self.assertFalse(any('hostfwd=' in arg for arg in command))

    def test_high_ram_q35_launch_and_accounting(self):
        common = ('cloud', 'qemu', 'kernel', Path('root.img'), 4)
        default = BOOT['command'](*common)
        altered = BOOT['command'](*common, ram_mib=4096)
        pos = default.index('-m') + 1
        self.assertEqual(default[pos], '512M')
        self.assertEqual(altered[pos], '4096M')
        altered[pos] = '512M'
        self.assertEqual(default, altered)
        for bad in [511, '4096M', True]:
            with self.assertRaises(ValueError):
                BOOT['command'](*common, ram_mib=bad)
        report = ('Keruba RAM total=4294426624 reserved=46096384 metadata=218103808 '
                  'managed=4030226432 ranges=2 first=0x10d000000')
        X['check_ram']([report], 4096)
        for lines in [[], [report, report], [report.replace('0x10d000000', '0xd000000')],
                      [report.replace('46096384', '0')]]:
            with self.assertRaises(ValueError):
                X['check_ram'](lines, 4096)
        with self.assertRaises(ValueError):
            X['check_ram']([report], 2048)

    def test_pinned_amd64_observations(self):
        raw = transcript('keruba', 4, True)
        check = CHECK['check_serial']
        check(raw, 'keruba', 4, True, platform=PLATFORM)
        for change in [(b'623', b'614'), (b'x86_64', b'aarch64'), (b'33117904', b'33163072'),
                       (b'CPL3', b'EL0'), (b'Linux 6.12.121-keruba', b'Linux 6.12.121'),
                       (b'SMP parked=3', b'SMP parked=2')]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                check(raw.replace(*change), 'keruba', 4, True, platform=PLATFORM)
        for change in [(b'arch=amd64', b'arch=arm64'), (b'linux-x86_64', b'linux-aarch64'),
                       (b'unit=started', b'unit=stopped'), (b'HANDOFF current=', b'HANDOFF before=')]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                HANDOFF['check_handoff'](raw.replace(*change), 'keruba', platform=PLATFORM)

    def test_parent_and_child_disks_reverified_before_journal_review(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder).resolve()
            qemu = out / 'qemu'
            qemu.write_bytes(b'fixture')
            for system, filename in BASE['KERNELS'].items():
                (out / filename).write_bytes(system.encode())
            (out / 'pristine.img').write_bytes(b'clean')
            X['write_json'](out / 'machine.json', {
                'schema': X['SCHEMA'], 'profile': 'cloud', 'cpus': [1, 4], 'accel': 'kvm',
                'qemu': str(qemu), 'qemu_sha256': X['sha'](qemu), 'version': 'fixture',
            })
            pin = X['sha'](out / BASE['KERNELS']['linux'])
            fixture = replace(IMAGES['PROFILES']['cloud'], disk_sha256=X['sha'](out / 'pristine.img'))
            launches = []

            def boot(command, timeout, case, *, drive):
                cpus = int(command[command.index('-smp') + 1])
                system = case.name.rsplit('-', 1)[-1]
                previous = case.name.partition('-to-')[0].encode()
                exchange = b'-to-' in case.name.encode()
                disk = case / 'root.img'
                self.assertEqual(disk.read_bytes(), previous if exchange else b'clean')
                disk.write_bytes(case.name.encode())
                data = transcript(system, cpus, exchange)
                (case / 'serial.bin').write_bytes(data)
                (case / 'qemu-stderr.bin').write_bytes(b'')
                launches.append(case.name)
                return data, b'', 0

            with (patch.dict(BASE, LINUX_SHA=pin), patch.dict(IMAGES['PROFILES'], cloud=fixture),
                  patch.dict(IMAGES, check=lambda profile, path: 'clean'),
                  patch.dict(HANDOFF['CHECK']['SMOKE'], boot=boot)):
                X['inspect_run'](out, review=False)
                self.assertEqual(len(launches), 8)
                _, fresh = X['retained_journal_inputs'](out)
                _, pairs = X['retained_handoff_inputs'](out)
                self.assertEqual([row[0] for row in fresh + pairs], launches)
                self.assertEqual([row[-1] for row in pairs],
                                 [b'Linux 6.12.121-keruba', b'Linux 6.12.121'] * 2)
                for name in ('1cpu-keruba', '4cpu-linux-to-keruba'):
                    for artifact in ('root.img', 'stdin.bin', 'serial.bin'):
                        target = out / name / artifact
                        previous = target.read_bytes()
                        target.write_bytes(previous + b'changed')
                        with self.subTest(name=name, artifact=artifact), self.assertRaises(ValueError):
                            X['retained_handoff_inputs'](out)
                        target.write_bytes(previous)
                report = json.loads((out / 'result.json').read_text())
                self.assertFalse(report['partial'])
                self.assertEqual(len(launches), 8)


if __name__ == '__main__':
    unittest.main()
