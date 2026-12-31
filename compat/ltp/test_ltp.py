# SPDX-License-Identifier: MIT
import json
from pathlib import Path
import runpy
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
RUN = runpy.run_path(str(HERE / 'run.py'))
F = RUN['F']
BUILD = runpy.run_path(str(HERE / 'prepare.py'))


def body(passed=2, failed=0, broken=0, skipped=0, warnings=0):
    return ('Summary:\n' + ''.join(f'{key}  {value}\n' for key, value in zip(
        RUN['COUNTERS'], (passed, failed, broken, skipped, warnings))))


def serial(arch='aarch64', case='close02', exit_code=0):
    level = 'CPL3' if arch == 'x86_64' else 'EL0'
    return (f'Keruba {level} /sbin/init entry=0xc000000\nK-LTP system Linux 6.12.121-keruba {arch}\n'
            f'K-LTP mounts proc tmpfs\nK-LTP begin {case}\n{body()}\n'
            f'K-LTP end {case} {exit_code}\nKeruba power down\n').replace('\n', '\r\n').encode()


class Results(unittest.TestCase):
    def test_summary_and_exit_bits_are_both_significant(self):
        for output, status, expected in [
            (body(), 0, 'pass'), ('foo 1 TPASS : complete', 0, 'pass'),
            ('unsupported: TCONF', 32, 'skip'), (body(0, skipped=2), 32, 'skip'),
            (body(skipped=1), 0, 'partial'), (body(warnings=1), 4, 'warning'),
            (body(failed=1), 0, 'fail'), (body(), 1, 'fail'),
            ('setup: TBROK', 2, 'broken'), (body(failed=1, broken=1), 3, 'broken'),
            (body(), 139, 'signal'), ('', 127, 'harness'), ('', 0, 'harness'),
            (body() + body(), 0, 'harness'), ('Summary:\npassed 1', 0, 'harness'),
            (body(0), 0, 'harness'),
        ]:
            with self.subTest(status=status, expected=expected):
                self.assertEqual(RUN['classify'](output, status)[0], expected)

    def test_guest_exit_and_timeout_are_not_ltp_success(self):
        observe = RUN['observe']
        raw = serial()
        for data, err, rc, expired, outcome in [
            (raw, b'', 0, False, 'pass'), (raw, b'', None, True, 'timeout'),
            (raw, b'QEMU error', 1, False, 'harness'),
            (raw.replace(b'power down', b'panicked at'), b'', 0, False, 'guest'),
            (serial('x86_64'), b'', 0, False, 'harness'),
            (serial(case='dup01'), b'', 0, False, 'harness'),
            (raw + raw, b'', 0, False, 'harness'),
            (raw.replace(b'proc tmpfs', b'proc ext4'), b'', 0, False, 'harness'),
            (raw.partition(b'K-LTP end')[0], b'', 0, False, 'harness'),
        ]:
            result = observe(data, err, rc, expired, 'keruba', 'aarch64', 'close02')
            self.assertEqual(result['outcome'], outcome)

    def test_fixed_catalog_and_disposable_commands(self):
        catalog = F['catalog']()
        matrix = json.loads((HERE.parent / 'linux-matrix.json').read_text())
        surfaces = {s['id'] for s in matrix['surfaces']}
        self.assertTrue(all(c['surface'] in surfaces and c['args'] == [] for c in catalog.values()))
        self.assertEqual(len(catalog), 82)
        for arch, platform in [('aarch64', 'arm64'), ('x86_64', 'amd64')]:
            with tempfile.TemporaryDirectory() as folder:
                work = Path(folder)
                prepare = BUILD['build_command'](arch, work, work)
                self.assertIn(f'linux/{platform}', prepare)
                self.assertEqual(prepare[prepare.index('--network') + 1], 'none')
                command = RUN['command'](arch, 'qemu', 'kernel', work / 'root.img', 'close02')
                self.assertIn('keruba.ltp=close02', command[command.index('-append') + 1])
                self.assertEqual(command[command.index('-smp') + 1], '1')
                self.assertFalse(any('hostfwd' in arg for arg in command))
                with self.assertRaises(ValueError):
                    RUN['command'](arch, 'qemu', 'kernel', work / 'root.img', 'not_selected')

    def test_incomplete_case_is_never_relaunched(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            case = out / 'close02'
            case.mkdir()
            (case / 'serial.bin').write_bytes(b'first attempt')
            with self.assertRaisesRegex(ValueError, 'incomplete attempt'):
                RUN['launch'](out, {}, case.name, True)
            self.assertEqual((case / 'serial.bin').read_bytes(), b'first attempt')


if __name__ == '__main__':
    unittest.main()
