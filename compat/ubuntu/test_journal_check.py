# SPDX-License-Identifier: MIT
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'journal_check.py'))
SERVER_SAMPLE = runpy.run_path(str(HERE / 'test_server_check.py'))['transcript']
PATH = b'/var/log/journal/abcdef0123456789abcdef0123456789/system.journal'


def transcript():
    return b'\r\n'.join([
        f"[    0.000000] Linux version {CHECK['REF'].LINUX_VERSION} (builder)".encode(),
        b'KERUBA-JOURNAL-MOUNTED-READ-ONLY',
        b'KERUBA-JOURNAL-FILE: ' + PATH,
        b'KERUBA-JOURNAL-VERIFY-BEGIN',
        b'PASS: ' + PATH,
        b'KERUBA-JOURNAL-VERIFY-END',
        b'KERUBA-JOURNAL-ENTRIES-BEGIN',
        CHECK['PROBE'],
        b'Journal stopped',
        b'KERUBA-JOURNAL-ENTRIES-END',
        b'KERUBA-JOURNAL-UNMOUNTED',
        b'KERUBA-JOURNAL-STATUS:0',
        b'[    4.000000] reboot: Power down',
    ])


def server_fixture(root, systems):
    boots = []
    for system in systems:
        for cpus in (1, 4):
            name = f'{cpus}cpu-{system}'
            case = root / name
            case.mkdir()
            serial = case / 'serial.bin'
            serial.write_bytes(SERVER_SAMPLE(system, cpus))
            (case / 'status.json').write_text('0\n')
            disk = case / 'root.img'
            disk.write_bytes(name.encode())
            boots.append({'case': name, 'system': system, 'cpus': cpus,
                          'serial_sha256': CHECK['sha'](serial), 'after': CHECK['sha'](disk)})
    report = {'schema': 'keruba-ubuntu-server/1', 'partial': systems == ('linux',), 'cpus': [1, 4],
              'probe': CHECK['PROBE'].decode(), 'systemd_version': CHECK['SERVER']['SYSTEMD_VERSION'],
              'boots': boots}
    (root / 'result.json').write_text(json.dumps(report))
    return report


class UbuntuJournalCheck(unittest.TestCase):
    def test_exact_path_pass_and_unmount(self):
        self.assertEqual(CHECK['check_serial'](transcript()), PATH.decode())
        for old, new, message in (
            (b'PASS: ' + PATH, b'PASS: ' + PATH + b'\r\nPASS: ' + PATH, 'single PASS'),
            (b'PASS: ' + PATH, b'PASS: /other.journal', 'single PASS'),
            (PATH, b'/tmp/system.journal', 'system.journal path'),
            (b'KERUBA-JOURNAL-UNMOUNTED', b'', 'verifier stages'),
            (b'KERUBA-JOURNAL-STATUS:0', b'KERUBA-JOURNAL-STATUS:1', 'nonzero guest status'),
            (b'reboot: Power down', b'Kernel panic', 'power down cleanly'),
        ):
            with self.subTest(old=old), self.assertRaisesRegex(ValueError, message):
                CHECK['check_serial'](transcript().replace(old, new, 1))

    def test_probe_lines_must_come_from_journal_entries(self):
        raw = transcript()
        probe = CHECK['PROBE']
        stop = b'Journal stopped'
        for candidate, message in (
            (probe + b'\r\n' + raw.replace(probe, b'Missing'), 'exact Ubuntu Server probe'),
            (raw.replace(probe, probe + b'\r\n' + probe), 'exact Ubuntu Server probe'),
            (raw.replace(probe + b'\r\n' + stop, stop + b'\r\n' + probe), 'out-of-order journal shutdown'),
        ):
            with self.subTest(message=message), self.assertRaisesRegex(ValueError, message):
                CHECK['check_serial'](candidate)

    def test_retained_partial_and_full_boot_plans(self):
        for systems in (('linux',), ('linux', 'keruba')):
            with self.subTest(systems=systems), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                report = server_fixture(root, systems)
                retained, sources = CHECK['retained_inputs'](root)
                self.assertEqual(retained, root.resolve())
                self.assertEqual([name for name, _, _ in sources], [boot['case'] for boot in report['boots']])
                self.assertEqual([digest for _, _, digest in sources], [boot['after'] for boot in report['boots']])
                report['boots'].pop()
                (root / 'result.json').write_text(json.dumps(report))
                with self.assertRaisesRegex(ValueError, 'missing Ubuntu Server boots'):
                    CHECK['retained_inputs'](root)

    def test_readonly_guest_arguments_and_copy_digest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / 'root.img'
            source.write_bytes(b'retained disk')

            def boot(command, timeout, out):
                flags = json.loads(command[command.index('-blockdev') + 1])
                self.assertTrue(flags['read-only'])
                self.assertTrue(flags['file']['read-only'])
                self.assertEqual(Path(flags['file']['filename']), (out / 'journal.img').resolve())
                (out / 'journal.img').write_bytes(b'changed copy')
                (out / 'serial.bin').write_bytes(transcript())
                return transcript(), b'', 0

            with patch.dict(CHECK['SMOKE'], {'boot': boot}), self.assertRaisesRegex(ValueError, 'disk digest changed'):
                CHECK['verify_disk'](root / 'case', 'qemu', root / 'Image', root / 'verify.cpio',
                                     source, CHECK['sha'](source), 1)
            self.assertEqual(source.read_bytes(), b'retained disk')


if __name__ == '__main__':
    unittest.main()
