# SPDX-License-Identifier: MIT
"""Validate the exact thread/process payload and launch evidence."""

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


class ThreadProcessChecks(unittest.TestCase):
    def test_payload_requires_exact_names_steps_and_order(self):
        cases = ('04', '02')
        raw = serial('linux', cases)
        expected = b'KERUBA-PTHREAD 04 STEP 02 directed signal handler ran and the pending futex returned EINTR'
        markers = CHECK['payload'](raw, cases)
        self.assertIn(expected, markers)
        self.assertEqual(len(markers), 8)
        for altered in (
            raw.replace(b'futex-eintr', b'futex-signal'),
            raw.replace(expected, expected.replace(b'EINTR', b'EAGAIN')),
            raw.replace(b'04 STEP 02', b'04 STEP 01'),
            raw.replace(b'02 PASS', b'02 FAIL'),
            raw.replace(b'04 STEP 01', b'04 STEP 01\rjunk'),
            serial('linux', tuple(reversed(cases))),
            raw + b'KERUBA-PTHREAD 02 PASS exec-signal-state\n',
        ):
            with self.subTest(altered=altered[:160]), self.assertRaises(ValueError):
                CHECK['payload'](altered, cases)
        for invalid in ((), ('02', '02'), ('06',), ([1],), '04'):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                CHECK['payload'](raw, invalid)

    def test_pair_rejects_different_inputs(self):
        for arch in ('aarch64', 'x86_64'):
            with self.subTest(arch=arch), TemporaryDirectory() as folder:
                root = Path(folder).resolve()
                linux, keruba = root / 'linux', root / 'keruba'
                record(linux, 'linux', arch=arch)
                launch = record(keruba, 'keruba', arch=arch)
                self.assertEqual(CHECK['compare'](linux, keruba), list(CASES))
                for key, value in (('cpus', 1), ('disk_sha256', '3' * 64), ('qemu_sha256', '3' * 64),
                                   ('argv', [*launch['argv'], '-S'])):
                    (keruba / 'launch.json').write_text(json.dumps({**launch, key: value}))
                    with self.subTest(key=key), self.assertRaisesRegex(ValueError, 'paired captures'):
                        CHECK['compare'](linux, keruba)

    def test_evidence_requires_the_reference_and_successful_shutdown(self):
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
            (linux / 'status.json').write_text('1\n')
            with self.assertRaisesRegex(ValueError, 'QEMU status'):
                CHECK['capture'](linux, 'linux')
            (linux / 'status.json').write_text('0\n')
            raw = serial('linux', tuple(CASES))
            for altered in (
                raw.replace(b'K-THREADS end 03 0', b'K-THREADS end 03 1'),
                raw.replace(b'reboot: Power down', b'reboot: Restarting'),
                raw.replace(b'reboot: Power down', b'Kernel panic'),
                raw.replace(b'K-THREADS start 04', b'K-THREADS start 03'),
                raw.replace(b'K-THREADS start 04\r\nKERUBA-PTHREAD 04 BEGIN futex-eintr',
                            b'KERUBA-PTHREAD 04 BEGIN futex-eintr\r\nK-THREADS start 04'),
            ):
                (linux / 'serial.bin').write_bytes(altered)
                with self.assertRaises((RuntimeError, ValueError)):
                    CHECK['capture'](linux, 'linux')


if __name__ == '__main__':
    unittest.main()
