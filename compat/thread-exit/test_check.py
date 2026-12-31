# SPDX-License-Identifier: MIT
import json
from pathlib import Path
import runpy
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
ROOT = HERE.parents[1] / 'target/integration/threads/exit-agent'
CASES = tuple(CHECK['CASES'])


def console(cases, system):
    lines = [f'K-THREADS ready aarch64 {",".join(cases)}']
    for number in cases:
        name, steps = CHECK['CASES'][number]
        lines.extend((f'K-THREADS start {number}', f'KERUBA-PTHREAD {number} BEGIN {name}'))
        lines.extend(f'KERUBA-PTHREAD {number} STEP {i:02d} observation {i}' for i in range(1, steps + 1))
        lines.extend((f'KERUBA-PTHREAD {number} PASS {name}', f'K-THREADS end {number} 0'))
    lines.append('K-THREADS done')
    lines.append('Keruba power down' if system == 'keruba' else '[  1.000000] reboot: Power down')
    return ('\r\n'.join(lines) + '\r\n').encode()


def write_run(folder, system):
    folder.mkdir()
    arch, cpus = 'aarch64', 4
    path = str(folder.resolve())
    launch = {'system': system, 'arch': arch, 'cpus': cpus, 'cases': CASES,
              'kernel_sha256': CHECK['LINUX_SHA'][arch] if system == 'linux' else '1' * 64,
              'disk_sha256': '2' * 64, 'qemu_sha256': '3' * 64,
              'argv': CHECK['BASE']['command'](arch, f'{path}/qemu', f'{path}/kernel',
                                               f'{path}/root.img', cpus, CASES)}
    (folder / 'launch.json').write_text(json.dumps(launch))
    (folder / 'status.json').write_text('0\n')
    (folder / 'stderr.bin').write_bytes(b'')
    (folder / 'serial.bin').write_bytes(console(CASES, system))


class ExitChecks(unittest.TestCase):
    def test_payload_rejects_wrong_names_steps_and_extra_lines(self):
        raw = console(('03', '07'), 'linux')
        self.assertEqual(len(CHECK['payload'](raw, ('03', '07'))), 7)
        for output in (raw.replace(b'robust-recover', b'wrong-name'),
                       raw.replace(b'03 STEP 01', b'03 STEP 02'),
                       raw + b'KERUBA-PTHREAD 07 PASS robust-list\n'):
            with self.assertRaises(ValueError):
                CHECK['payload'](output, ('03', '07'))

    def test_paired_runs_keep_all_cases_and_reject_changed_inputs(self):
        ROOT.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='test-check-', dir=ROOT) as folder:
            linux, keruba = Path(folder) / 'linux', Path(folder) / 'keruba'
            write_run(linux, 'linux')
            write_run(keruba, 'keruba')
            self.assertEqual(CHECK['compare'](linux, keruba), list(CASES))
            index = keruba / 'launch.json'
            saved = json.loads(index.read_text())
            for field, value in [('disk_sha256', '6' * 64), ('argv', [*saved['argv'], '-S'])]:
                index.write_text(json.dumps(dict(saved, **{field: value})))
                with self.assertRaisesRegex(ValueError, 'paired captures'):
                    CHECK['compare'](linux, keruba)
            index.write_text(json.dumps(saved))
            serial = keruba / 'serial.bin'
            serial.write_bytes(serial.read_bytes().replace(b'observation 1', b'changed step'))
            with self.assertRaisesRegex(ValueError, 'different case payloads'):
                CHECK['compare'](linux, keruba)

    def test_clean_shutdown_and_qemu_exit_are_required(self):
        ROOT.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='test-check-', dir=ROOT) as folder:
            keruba = Path(folder) / 'keruba'
            write_run(keruba, 'keruba')
            serial = keruba / 'serial.bin'
            serial.write_bytes(serial.read_bytes().replace(
                b'Keruba power down', b'Keruba disk shutdown errno 5\r\nKeruba power down'))
            with self.assertRaisesRegex(RuntimeError, 'disk shutdown errno 5'):
                CHECK['capture'](keruba, 'keruba')
            (keruba / 'status.json').write_text('1')
            with self.assertRaisesRegex(ValueError, 'QEMU status'):
                CHECK['capture'](keruba, 'keruba')


if __name__ == '__main__':
    unittest.main()
