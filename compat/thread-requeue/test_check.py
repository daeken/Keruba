# SPDX-License-Identifier: MIT
"""Exercise the exact requeue payload, Linux boot checks and paired inputs."""

import json
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
BASE, EXIT, CASES = (CHECK[name] for name in ('BASE', 'EXIT', 'CASES'))


def serial(system, cases, arch='aarch64'):
    lines = []
    if system == 'linux':
        lines.extend(('[    0.000000] Linux version 6.12.121 (builder) #1 SMP',
                      '[    0.100000] smp: Brought up 1 node, 4 CPUs'))
    lines.append(f'K-THREADS ready {arch} {",".join(cases)}')
    for case in cases:
        name, *steps = CASES[case]
        prefix = f'KERUBA-PTHREAD {case} '
        lines.extend((f'K-THREADS start {case}', prefix + 'BEGIN ' + name))
        lines.extend(prefix + f'STEP {number:02d} ' + step for number, step in enumerate(steps, 1))
        lines.extend((prefix + 'PASS ' + name, f'K-THREADS end {case} 0'))
    terminal = 'Keruba power down' if system == 'keruba' else '[    4.000000] reboot: Power down'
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


class RequeueChecks(unittest.TestCase):
    def test_payload_requires_exact_terminated_markers_in_order(self):
        cases = ('02', '04', '05')
        raw = serial('linux', cases)
        self.assertEqual(len(CHECK['payload'](raw, cases)), 13)
        for altered in (
            raw.replace(b'same-key moves were counted', b'same-key moves were rejected'),
            raw.replace(b'04 STEP 02 ', b'04 STEP 01 '),
            raw.replace(b'05 STEP 03 ', b'05 STEP 02 '),
            raw.replace(b'02 PASS private-counts\r\n', b''),
            raw + b'KERUBA-PTHREAD 02 PASS private-counts',
            raw + b'KERUBA-PTHREAD 02 PASS private-counts\n',
            serial('linux', tuple(reversed(cases))),
        ):
            with self.subTest(altered=altered[:100]), self.assertRaises(ValueError):
                CHECK['payload'](altered, cases)
        for invalid in ((), ('02', '02'), ('06',), ([1],), '04'):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                CHECK['payload'](raw, invalid)

    def test_linux_requires_the_pinned_profile_and_successful_shutdown(self):
        with TemporaryDirectory() as folder:
            linux = Path(folder) / 'linux'
            launch = record(linux, 'linux')
            (linux / 'launch.json').write_text(json.dumps({**launch, 'kernel_sha256': '3' * 64}))
            with self.assertRaisesRegex(ValueError, 'pinned Linux'):
                CHECK['capture'](linux, 'linux')
            (linux / 'launch.json').write_text(json.dumps(launch))
            (linux / 'status.json').write_text('1\n')
            with self.assertRaisesRegex(ValueError, 'QEMU status'):
                CHECK['capture'](linux, 'linux')
            (linux / 'status.json').write_text('0\n')
            raw = serial('linux', tuple(CASES))
            for old, new in (
                (b'Linux version 6.12.121', b'Linux version 6.12.120'),
                (b'4 CPUs', b'1 CPU'),
                (b'K-THREADS end 03 0', b'K-THREADS end 03 1'),
                (b'reboot: Power down', b'reboot: Restarting'),
                (b'reboot: Power down', b'Kernel panic'),
            ):
                (linux / 'serial.bin').write_bytes(raw.replace(old, new))
                with self.subTest(old=old), self.assertRaises((RuntimeError, ValueError)):
                    CHECK['capture'](linux, 'linux')

    def test_pair_requires_the_same_inputs_and_machine(self):
        for arch in ('aarch64', 'x86_64'):
            with self.subTest(arch=arch), TemporaryDirectory() as folder:
                root = Path(folder)
                linux, keruba = root / 'linux', root / 'keruba'
                record(linux, 'linux', arch=arch)
                launch = record(keruba, 'keruba', arch=arch)
                self.assertEqual(CHECK['compare'](linux, keruba), list(CASES))
                for key, value in (('cpus', 1), ('disk_sha256', '3' * 64), ('qemu_sha256', '3' * 64),
                                   ('argv', [*launch['argv'], '-S'])):
                    (keruba / 'launch.json').write_text(json.dumps({**launch, key: value}))
                    with self.subTest(key=key), self.assertRaisesRegex(ValueError, 'paired captures'):
                        CHECK['compare'](linux, keruba)


if __name__ == '__main__':
    unittest.main()
