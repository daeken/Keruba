# SPDX-License-Identifier: MIT
import json
from pathlib import Path
import runpy
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
CASES = tuple(CHECK['CASES'])


def console(cases, system, arch):
    lines = [f'K-THREADS ready {arch} {",".join(cases)}']
    for number in cases:
        name, steps = CHECK['CASES'][number]
        lines.extend((f'K-THREADS start {number}', f'KERUBA-PTHREAD {number} BEGIN {name}'))
        lines.extend(f'KERUBA-PTHREAD {number} STEP {i:02d} {step}' for i, step in enumerate(steps, 1))
        lines.extend((f'KERUBA-PTHREAD {number} PASS {name}', f'K-THREADS end {number} 0'))
    lines.append('K-THREADS done')
    lines.append('Keruba power down' if system == 'keruba' else '[  1.000000] reboot: Power down')
    return ('\r\n'.join(lines) + '\r\n').encode()


def write_run(folder, system, arch='aarch64', cpus=4):
    folder.mkdir()
    path = str(folder.resolve())
    launch = {'system': system, 'arch': arch, 'cpus': cpus, 'cases': CASES,
              'kernel_sha256': CHECK['LINUX_SHA'][arch] if system == 'linux' else '1' * 64,
              'disk_sha256': '2' * 64, 'qemu_sha256': '3' * 64,
              'argv': CHECK['BASE']['command'](arch, f'{path}/qemu', f'{path}/kernel',
                                               f'{path}/root.img', cpus, CASES)}
    (folder / 'launch.json').write_text(json.dumps(launch))
    (folder / 'status.json').write_text('0\n')
    (folder / 'stderr.bin').write_bytes(b'')
    (folder / 'serial.bin').write_bytes(console(CASES, system, arch))


class RobustChecks(unittest.TestCase):
    def test_validate_selected_case_order(self):
        cases = ('06', '03')
        raw = console(cases, 'linux', 'aarch64')
        self.assertEqual(len(CHECK['payload'](raw, cases)), 7)
        for selection in (('03', '06'), ('06', '06'), ('07',), (), '06'):
            with self.subTest(selection=selection), self.assertRaises(ValueError):
                CHECK['payload'](raw, selection)

    def test_reject_changed_values_and_markers(self):
        raw = console(CASES, 'linux', 'aarch64')
        self.assertEqual(len(CHECK['payload'](raw, CASES)), 22)
        mutations = (
            (b'24-byte length', b'16-byte length'),
            (b'exited 81', b'exited 82'),
            (b'negative-offset owned word', b'positive-offset owned word'),
            (b'kept WAITERS', b'cleared WAITERS'),
            (b"the parent's word was unchanged", b"the parent's word became OWNER_DIED"),
            (b'linked pending word and its successor', b'linked pending word'),
            (b'node 2049 kept its owner', b'node 2049 became OWNER_DIED'),
            (b'pending word also became OWNER_DIED', b'pending word kept its owner'),
            (b'replacement image was live', b'replacement image had exited'),
            (b'reaped exit 86', b'reaped exit 0'),
            (b'04 STEP 02', b'04 STEP 01'),
            (b'PASS robust-exec', b'FAIL robust-exec'),
        )
        for original, changed in mutations:
            with self.subTest(original=original, changed=changed), self.assertRaises(ValueError):
                CHECK['payload'](raw.replace(original, changed), CASES)
        with self.assertRaisesRegex(ValueError, 'unexpected native robust-list case payload'):
            CHECK['payload'](raw + b'KERUBA-PTHREAD 06 PASS robust-exec\r\n', CASES)

    def test_compare_profiles_and_detect_changed_inputs(self):
        for arch in ('aarch64', 'x86_64'):
            for cpus in (1, 4):
                with self.subTest(arch=arch, cpus=cpus), tempfile.TemporaryDirectory() as folder:
                    linux, keruba = Path(folder) / 'linux', Path(folder) / 'keruba'
                    write_run(linux, 'linux', arch, cpus)
                    write_run(keruba, 'keruba', arch, cpus)
                    self.assertEqual(CHECK['compare'](linux, keruba), list(CASES))
                    index = keruba / 'launch.json'
                    saved = json.loads(index.read_text())
                    for field, value in [('disk_sha256', '6' * 64), ('argv', [*saved['argv'], '-S'])]:
                        index.write_text(json.dumps(dict(saved, **{field: value})))
                        with self.assertRaisesRegex(ValueError, 'paired captures'):
                            CHECK['compare'](linux, keruba)

    def test_require_pinned_reference_and_cpu_profile(self):
        with tempfile.TemporaryDirectory() as folder:
            linux = Path(folder) / 'linux'
            write_run(linux, 'linux')
            index = linux / 'launch.json'
            launch = json.loads(index.read_text())
            for field, value, error in (
                ('kernel_sha256', '1' * 64, 'wrong pinned Linux reference'),
                ('cpus', 2, 'wrong linux capture profile'),
                ('cpus', True, 'wrong linux capture profile'),
            ):
                index.write_text(json.dumps(dict(launch, **{field: value})))
                with self.subTest(field=field, value=value), self.assertRaisesRegex(ValueError, error):
                    CHECK['capture'](linux, 'linux')

    def test_require_case_exit_and_clean_shutdown(self):
        with tempfile.TemporaryDirectory() as folder:
            keruba = Path(folder) / 'keruba'
            write_run(keruba, 'keruba')
            serial = keruba / 'serial.bin'
            raw = serial.read_bytes()
            serial.write_bytes(raw.replace(b'K-THREADS end 04 0', b'K-THREADS end 04 1'))
            with self.assertRaisesRegex(ValueError, 'case status failed'):
                CHECK['capture'](keruba, 'keruba')
            serial.write_bytes(raw.replace(b'Keruba power down', b''))
            with self.assertRaisesRegex(RuntimeError, 'guest did not complete shutdown'):
                CHECK['capture'](keruba, 'keruba')
            serial.write_bytes(raw.replace(
                b'Keruba power down', b'Keruba disk shutdown errno 5\r\nKeruba power down'))
            with self.assertRaisesRegex(RuntimeError, 'disk shutdown errno 5'):
                CHECK['capture'](keruba, 'keruba')
            serial.write_bytes(raw)
            (keruba / 'status.json').write_text('1')
            with self.assertRaisesRegex(ValueError, 'QEMU status'):
                CHECK['capture'](keruba, 'keruba')
            (keruba / 'status.json').write_text('0')
            (keruba / 'stderr.bin').write_bytes(b'QEMU error')
            with self.assertRaisesRegex(ValueError, 'QEMU status or stderr'):
                CHECK['capture'](keruba, 'keruba')


if __name__ == '__main__':
    unittest.main()
