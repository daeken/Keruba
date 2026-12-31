# SPDX-License-Identifier: MIT
"""Exercise exact synchronization payload and Ubuntu Base evidence validation."""

import json
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
BASE, EXIT, CASES = (CHECK[name] for name in ('BASE', 'EXIT', 'CASES'))


def serial(system, cases, arch='aarch64'):
    lines = [f'K-THREADS ready {arch} {",".join(cases)}']
    for case in cases:
        name, *steps = CASES[case]
        prefix = f'KERUBA-PTHREAD {case} '
        lines.extend((f'K-THREADS start {case}', prefix + 'BEGIN ' + name))
        lines.extend(prefix + f'STEP {number:02d} ' + step for number, step in enumerate(steps, 1))
        lines.extend((prefix + 'PASS ' + name, f'K-THREADS end {case} 0'))
    terminal = 'Keruba power down' if system == 'keruba' else '[    1.234567] reboot: Power down'
    lines.extend(('K-THREADS done', terminal, ''))
    return '\r\n'.join(lines).encode()


def record(folder, system, cases=tuple(CASES), arch='aarch64'):
    folder.mkdir()
    argv = BASE['command'](arch, folder / 'qemu', folder / 'kernel', folder / 'root.img', 4, cases)
    launch = {
        'arch': arch, 'system': system, 'cpus': 4, 'cases': cases, 'argv': list(map(str, argv)),
        'kernel_sha256': EXIT['LINUX_SHA'][arch] if system == 'linux' else '0' * 64,
        'disk_sha256': '1' * 64, 'qemu_sha256': '2' * 64,
    }
    (folder / 'launch.json').write_text(json.dumps(launch))
    (folder / 'status.json').write_text('0\n')
    (folder / 'stderr.bin').write_bytes(b'')
    (folder / 'serial.bin').write_bytes(serial(system, cases, arch))
    return launch


class SynchronizationChecks(unittest.TestCase):
    def test_requires_exact_case_names_and_step_text(self):
        cases = ('03', '07')
        raw = serial('linux', cases)
        markers = CHECK['payload'](raw, cases)
        self.assertIn(b'KERUBA-PTHREAD 03 STEP 01 two simultaneous readers excluded a writer', markers)
        self.assertEqual(len(markers), 8)
        for altered in (
            raw.replace(b'rwlock-transfer', b'new-rwlock-name'),
            raw.replace(b'two simultaneous readers excluded a writer', b'status looked good'),
            raw.replace(b'03 STEP 01', b'03 STEP 02'),
            raw.replace(b'03 PASS', b'03 FAIL'),
            raw + b'KERUBA-PTHREAD 07 PASS process-shared\n',
            raw.replace(b'03 STEP 01', b'03 STEP 01\rjunk'),
        ):
            with self.subTest(altered=altered[:145]), self.assertRaises(ValueError):
                CHECK['payload'](altered, cases)
        for invalid in ((), ('03', '03'), ('08',), ([1],)):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                CHECK['payload'](raw, invalid)

    def test_pairs_on_either_architecture_and_rejects_different_inputs(self):
        for arch in ('aarch64', 'x86_64'):
            with self.subTest(arch=arch), TemporaryDirectory() as folder:
                root = Path(folder).resolve()
                linux, keruba = root / 'linux', root / 'keruba'
                record(linux, 'linux', arch=arch)
                launch = record(keruba, 'keruba', arch=arch)
                self.assertEqual(CHECK['compare'](linux, keruba), list(CASES))
                for field, value in (('disk_sha256', '3' * 64), ('qemu_sha256', '3' * 64),
                                     ('argv', [*launch['argv'], '-S'])):
                    (keruba / 'launch.json').write_text(json.dumps({**launch, field: value}))
                    with self.subTest(field=field), self.assertRaisesRegex(ValueError, 'paired captures'):
                        CHECK['compare'](linux, keruba)

    def test_requires_pinned_reference_and_clean_boot_and_shutdown(self):
        with TemporaryDirectory() as folder:
            linux = Path(folder).resolve() / 'linux'
            launch = record(linux, 'linux')
            (linux / 'launch.json').write_text(json.dumps({**launch, 'kernel_sha256': '3' * 64}))
            with self.assertRaisesRegex(ValueError, 'pinned Linux'):
                CHECK['capture'](linux, 'linux')
            (linux / 'launch.json').write_text(json.dumps(launch))
            (linux / 'stderr.bin').write_bytes(b'QEMU diagnostic')
            with self.assertRaisesRegex(ValueError, 'QEMU status'):
                CHECK['capture'](linux, 'linux')
            (linux / 'stderr.bin').write_bytes(b'')
            raw = serial('linux', tuple(CASES))
            for altered in (
                raw.replace(b'K-THREADS end 03 0', b'K-THREADS end 03 1'),
                raw.replace(b'reboot: Power down', b'reboot: Restarting'),
                raw.replace(b'reboot: Power down', b'Kernel panic'),
                raw.replace(b'K-THREADS start 06', b'K-THREADS start 05'),
            ):
                (linux / 'serial.bin').write_bytes(altered)
                with self.assertRaises((RuntimeError, ValueError)):
                    CHECK['capture'](linux, 'linux')


if __name__ == '__main__':
    unittest.main()
