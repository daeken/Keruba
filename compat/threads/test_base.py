# SPDX-License-Identifier: MIT
import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from compat.threads import base


def serial(system, arch, cases=('01', '03')):
    lines = [f'K-THREADS ready {arch} {",".join(cases)}']
    for case in cases:
        lines.extend((f'K-THREADS start {case}', f'KERUBA-PTHREAD {case} BEGIN test-{case}',
                      f'KERUBA-PTHREAD {case} STEP 1 active', f'KERUBA-PTHREAD {case} PASS test-{case}',
                      f'K-THREADS end {case} 0'))
    lines.extend(('K-THREADS done', 'Keruba power down' if system == 'keruba'
                  else '[   1.250000] reboot: Power down'))
    return ('\r\n'.join(lines) + '\r\n').encode()


class BaseTests(unittest.TestCase):
    def test_runner_accepts_each_supported_cpu_count(self):
        with patch.object(base, 'boot', return_value=True) as boot:
            for n in range(1, 5):
                self.assertEqual(base.main(['run', 'aarch64', 'keruba', 'root.img', 'out',
                                            '--cpus', str(n), '--cases', '01']), 0)
                self.assertEqual(boot.call_args.args[0].cpus, n)

    def test_selection_preserves_order_and_rejects_invalid_lists(self):
        self.assertEqual(base.select(('13', '01')), ('13', '01'))
        for cases in ((), ('00',), ('14',), ('01', '01')):
            with self.subTest(cases=cases), self.assertRaisesRegex(ValueError, 'distinct'):
                base.select(cases)

    def test_qemu_profiles_boot_selected_cases_from_the_private_root(self):
        for arch in base.ARCHES:
            for cpus in (1, 2, 3, 4):
                with self.subTest(arch=arch, cpus=cpus):
                    cmd = base.command(arch, 'qemu', '/test/kernel', '/test/root.img', cpus, ('13', '03'),
                                       'kvm' if arch == 'x86_64' else None)
                    self.assertEqual(cmd[cmd.index('-smp') + 1], str(cpus))
                    append = cmd[cmd.index('-append') + 1]
                    self.assertIn('root=/dev/vda', append)
                    self.assertIn('init=/sbin/init', append)
                    self.assertIn('keruba.pthread=13,03', append)
                    self.assertTrue(any('restrict=on' in item for item in cmd))
                    self.assertFalse(any('hostfwd=' in item for item in cmd))
                    if arch == 'x86_64':
                        self.assertEqual(cmd[cmd.index('-accel') + 1], 'kvm')

    def test_reports_each_case_exit_with_independent_pass_marker(self):
        for arch in base.ARCHES:
            for system in ('linux', 'keruba'):
                raw = serial(system, arch).replace(b'K-THREADS end 01 0', b'K-THREADS end 01 61')
                with self.subTest(system=system, arch=arch):
                    self.assertEqual(base.observe(raw, system, arch, ('01', '03')),
                                     [('01', 61, False), ('03', 0, True)])

    def test_success_requires_ordered_probe_markers(self):
        raw = serial('linux', 'aarch64')
        begin, passed = b'KERUBA-PTHREAD 01 BEGIN test-01', b'KERUBA-PTHREAD 01 PASS test-01'
        raw = raw.replace(begin, b'<begin>').replace(passed, begin).replace(b'<begin>', passed)
        self.assertEqual(base.observe(raw, 'linux', 'aarch64', ('01', '03'))[0], ('01', 0, False))

    def test_rejects_disk_error_even_with_later_poweroff(self):
        raw = serial('keruba', 'x86_64').replace(
            b'Keruba power down',
            b'Keruba disk shutdown errno 5, shared writeback failed, offline check required\r\nKeruba power down')
        with self.assertRaisesRegex(RuntimeError, 'disk shutdown errno 5'):
            base.observe(raw, 'keruba', 'x86_64', ('01', '03'))

    def test_rejects_an_incomplete_capture(self):
        raw = serial('linux', 'aarch64')
        with self.assertRaisesRegex(RuntimeError, 'did not return a status'):
            base.observe(raw.replace(b'K-THREADS end 03 0', b''), 'linux', 'aarch64', ('01', '03'))
        with self.assertRaisesRegex(RuntimeError, 'did not complete shutdown'):
            base.observe(raw.replace(b'reboot: Power down', b''), 'linux', 'aarch64', ('01', '03'))

    def test_rejects_duplicate_control_and_foreign_probe_markers(self):
        raw = serial('linux', 'aarch64')
        for old, new, message in (
            (b'K-THREADS done', b'K-THREADS done\r\nK-THREADS done', 'unexpected guest case sequence'),
            (b'KERUBA-PTHREAD 01 STEP', b'KERUBA-PTHREAD 13 STEP', 'during case 01'),
            (b'K-THREADS done', b'KERUBA-PTHREAD 13 PASS other\r\nK-THREADS done', 'outside a selected case'),
        ):
            with self.subTest(message=message), self.assertRaisesRegex(RuntimeError, message):
                base.observe(raw.replace(old, new), 'linux', 'aarch64', ('01', '03'))

    def test_boot_leaves_pristine_disk_and_retains_raw_streams(self):
        base.BUILD.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='base-test-', dir=base.BUILD) as folder:
            scratch = Path(folder)
            image = scratch / 'root.img'
            with image.open('wb') as file:
                file.write(b'pristine')
                file.truncate(256 << 20)
            args = argparse.Namespace(arch='aarch64', system='linux', kernel=Path(sys.executable),
                                      disk=image, out=scratch / 'run', cases=('01',), cpus=4,
                                      timeout=5, qemu=sys.executable, accel=None)
            raw = serial('linux', 'aarch64', ('01',))
            diagnostics = b''

            image.chmod(0o444)

            def copy_fixture(source, target):
                self.assertEqual(source, image.resolve())
                self.assertNotEqual(target, source)
                with target.open('wb') as file:
                    file.write(b'pristine')
                    file.truncate(256 << 20)
                target.chmod(0o444)

            def fake_qemu(argv, *, stdout, stderr, **kwargs):
                disk = Path(json.loads(argv[argv.index('-blockdev') + 1])['file']['filename'])
                self.assertEqual(disk.stat().st_mode & 0o777, 0o600)
                with disk.open('rb') as file:
                    self.assertEqual(file.read(8), b'pristine')
                disk.write_bytes(b'booted')
                stdout.write(raw)
                stderr.write(diagnostics)
                return subprocess.CompletedProcess(argv, 0)

            with (patch.dict(base.CLOUD, _copy_file=copy_fixture),
                  patch.object(base.subprocess, 'run', side_effect=fake_qemu),
                  patch('builtins.print')):
                self.assertTrue(base.boot(args))
                self.assertEqual((args.out / 'stderr.bin').read_bytes(), b'')
                self.assertEqual({path.name for path in args.out.iterdir()}, {'serial.bin', 'stderr.bin', 'status.json', 'launch.json'})
                self.assertEqual(json.loads((args.out / 'status.json').read_text()), 0)
                launch = json.loads((args.out / 'launch.json').read_text())
                self.assertEqual(launch['cases'], ['01'])
                self.assertEqual(launch['disk_sha256'], base.CLOUD['sha'](image))
                diagnostics = b'stderr bytes'
                args.out = scratch / 'failed'
                with self.assertRaisesRegex(RuntimeError, 'QEMU reported diagnostics'):
                    base.boot(args)
            self.assertEqual(image.stat().st_mode & 0o777, 0o444)
            with image.open('rb') as file:
                self.assertEqual(file.read(8), b'pristine')
            self.assertEqual((args.out / 'serial.bin').read_bytes(), raw)
            self.assertEqual((args.out / 'stderr.bin').read_bytes(), b'stderr bytes')
            self.assertEqual({path.name for path in args.out.iterdir()}, {'serial.bin', 'stderr.bin', 'status.json', 'launch.json'})


if __name__ == '__main__':
    unittest.main()
