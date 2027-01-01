# SPDX-License-Identifier: MIT
import json
import os
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import Mock, patch

HERE = Path(__file__).resolve().parent
HANDOFF = runpy.run_path(str(HERE / 'cloud_handoff.py'))
SAMPLES = runpy.run_path(str(HERE / 'test_journal_check.py'))
CHECK = HANDOFF['CHECK']
CLOUD = HANDOFF['CLOUD']
FIRST = b'1' * 32
SECOND = b'2' * 32


def transcript(system, cpus=1, *, legacy=False):
    raw = SAMPLES['CLOUD_SAMPLE'](system, cpus, True)
    release = b'6.12.121-keruba' if system == 'keruba' else b'6.12.121'
    observations = [
        b'HANDOFF boot=-1 ' + FIRST, b'HANDOFF boot=0 ' + SECOND, b'HANDOFF current=' + SECOND,
        b'HANDOFF previous=Keruba Ubuntu Server journal check', b'HANDOFF unit=installed',
        b'HANDOFF unit=started', b'HANDOFF python=Linux ' + release, b'HANDOFF system=running',
    ]
    if not legacy:
        observations[4:4] = [
            b'HANDOFF package-arch=arm64',
            b'HANDOFF platform=linux-aarch64 aarch64-linux-gnu .cpython-314-aarch64-linux-gnu.so',
        ]
    return raw.replace(b'CLOUD-CHECK END', b'\r\n'.join([*observations, b'CLOUD-CHECK END']))


class CloudHandoff(unittest.TestCase):
    def test_current_checks_reject_generator_failures_and_preserve_legacy_review(self):
        check = HANDOFF['check_handoff']
        failure = (b'/usr/lib/systemd/system-generators/systemd-veritysetup-generator '
                   b'failed with exit status 127.\r\r\n')
        raw = transcript('keruba')
        with self.assertRaisesRegex(ValueError, 'generator'):
            check(raw.replace(b'HANDOFF unit=started', failure + b'HANDOFF unit=started'), 'keruba')
        old = transcript('keruba', legacy=True)
        self.assertEqual(check(failure + old, 'keruba', legacy=True)['previous_boot'], FIRST.decode())
        with self.assertRaises(ValueError):
            check(old, 'keruba')
        with self.assertRaises(ValueError):
            check(raw, 'keruba', legacy=True)
        self.assertEqual(len(HANDOFF['drive']()), len(HANDOFF['drive'](legacy=True)) + 2)

    def test_requires_distinct_current_and_previous_boot_and_matching_python(self):
        check = HANDOFF['check_handoff']
        for system in ('linux', 'keruba'):
            raw = transcript(system)
            self.assertEqual(check(raw, system)['current_boot'], SECOND.decode())
            bad = [
                raw.replace(FIRST, SECOND), raw.replace(b'current=' + SECOND, b'current=' + FIRST),
                raw.replace(b'boot=-1', b'boot=-2'), raw.replace(b'journal check', b'wrong message'),
                raw.replace(b'package-arch=arm64', b'package-arch=amd64'),
                raw.replace(b'linux-aarch64', b'keruba-aarch64'),
                raw.replace(b'.cpython-314-aarch64-linux-gnu.so', b'.so'),
                raw.replace(b'unit=started', b'unit=installed'), raw.replace(b'HANDOFF python=Linux ', b'HANDOFF python='),
                raw.replace(b'HANDOFF system=running', b'HANDOFF system=degraded'),
                raw.replace(b'CLOUD-CHECK END', b'HANDOFF system=running\r\nCLOUD-CHECK END'),
                raw.replace(b'HANDOFF system=running\r\nCLOUD-CHECK END', b'CLOUD-CHECK END\r\nHANDOFF system=running'),
            ]
            for edited in bad:
                with self.assertRaises(ValueError):
                    check(edited, system)
            with self.assertRaisesRegex(ValueError, 'wrong handoff'):
                check(raw, 'linux' if system == 'keruba' else 'keruba')

    def test_copies_all_four_disks_and_reviews_without_booting(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve() / 'cloud'
            root.mkdir()
            out = root.parent / 'handoff'
            launches = []

            def boot(command, timeout, case, drive):
                source, system = case.name.split('-to-')
                cpus = int(source.split('cpu-')[0])
                self.assertEqual(timeout, 90)
                self.assertEqual(drive, HANDOFF['drive']())
                self.assertIn(str(root / (system + '.Image')), command)
                disk = case / 'root.img'
                self.assertEqual(disk.read_bytes(), source.encode())
                disk.write_bytes(case.name.encode())
                raw = transcript(system, cpus)
                (case / 'serial.bin').write_bytes(raw)
                (case / 'qemu-stderr.bin').write_bytes(b'')
                launches.append(case.name)
                return raw, b'', 0

            with (SAMPLES['cloud_fixture'](root) as baseline,
                  patch.dict(HANDOFF['JOURNAL'], retained_cloud_inputs=SAMPLES['CHECK']['retained_cloud_inputs']),
                  patch.dict(HANDOFF['CONSOLE'], qemu_binary=lambda _: str(root / 'qemu')),
                  patch.dict(CLOUD, check=Mock(return_value='cloudimg-rootfs: 100 files, 1000 blocks\n')),
                  patch.dict(CHECK['SMOKE'], boot=boot)):
                HANDOFF['check'](out, root, 'qemu', review=False, timeout=90)
                path, inputs = HANDOFF['retained_handoff_inputs'](out, root, 'qemu')
                self.assertEqual(out, path)
                self.assertEqual(len(launches), 4)
                self.assertEqual([item[0] for item in inputs], launches)
                self.assertEqual([item[-1] for item in inputs],
                                 [b'Linux 6.12.121-keruba'] * 2 + [b'Linux 6.12.121'] * 2)
                report = json.loads((out / 'result.json').read_text())
                self.assertEqual(report['cloud_result_sha256'], CLOUD['sha'](root / 'result.json'))
                for boot, first in zip(report['boots'], baseline['boots'], strict=True):
                    self.assertEqual((boot['before'], boot['from'], boot['cpus']),
                                     (first['after'], first['system'], first['cpus']))
                    self.assertNotEqual(boot['system'], first['system'])
                    self.assertNotEqual(boot['after'], first['after'])
                    self.assertEqual((root / first['case'] / 'root.img').read_bytes(), first['case'].encode())
                (out / launches[0] / 'root.img').write_bytes(b'wrong disk')
                with self.assertRaisesRegex(ValueError, 'record changed'):
                    HANDOFF['check'](out, root, 'qemu', review=True)
                (root / baseline['boots'][0]['case'] / 'root.img').write_bytes(b'wrong source')
                with self.assertRaisesRegex(ValueError, 'post-shutdown disk digest changed'):
                    HANDOFF['check'](out, root, 'qemu', review=True)
                self.assertEqual(len(launches), 4)

    def test_sync_only_the_verified_private_copy_before_qemu(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            source = path / 'source'
            source.write_bytes(b'original')
            before = CLOUD['sha'](source)
            case = path / 'new'
            disk = case / 'root.img'
            order = []

            def sync(fd):
                self.assertTrue(os.path.samestat(disk.stat(), os.fstat(fd)))
                self.assertFalse(os.path.samestat(source.stat(), os.fstat(fd)))
                self.assertEqual(CLOUD['sha'](disk), before)
                self.assertFalse((case / 'launch.json').exists())
                order.append('fsync')

            def boot(command, timeout, directory, drive):
                self.assertEqual(directory, case)
                self.assertTrue((case / 'launch.json').exists())
                order.append('qemu')
                return b'', b'', 0

            with patch('os.fsync', side_effect=sync), patch.dict(CHECK['SMOKE'], boot=boot):
                HANDOFF['boot_case'](case, source, before, ['qemu'], 10, [])
            self.assertEqual(order, ['fsync', 'qemu'])
            self.assertEqual(CLOUD['sha'](source), before)

    def test_sync_error_stops_before_writing_a_launch(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            source, case = path / 'source', path / 'case'
            source.write_bytes(b'original')
            before = CLOUD['sha'](source)
            boot = Mock(side_effect=AssertionError('must not start QEMU'))
            with (patch('os.fsync', side_effect=OSError('host copy failed')),
                  patch.dict(CHECK['SMOKE'], boot=boot),
                  self.assertRaisesRegex(OSError, 'host copy failed')):
                HANDOFF['boot_case'](case, source, before, ['qemu'], 10, [])
            boot.assert_not_called()
            self.assertEqual(list(case.iterdir()), [case / 'root.img'])
            self.assertEqual(CLOUD['sha'](source), before)

    def test_rejects_alias_or_wrong_copy_before_launch(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / 'disk'
            source.write_bytes(b'original')
            launch = Mock()
            for index, copy in enumerate((lambda src, dst: dst.hardlink_to(src),
                                          lambda src, dst: dst.write_bytes(b'wrong'))):
                with (patch.dict(CHECK, launch_case=launch), patch.dict(CLOUD, _copy_file=copy),
                      self.assertRaisesRegex(ValueError, 'wrong handoff copy')):
                    HANDOFF['boot_case'](root / str(index), source, CLOUD['sha'](source), [], 10, [])
            launch.assert_not_called()


if __name__ == '__main__':
    unittest.main()
