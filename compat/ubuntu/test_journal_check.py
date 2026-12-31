# SPDX-License-Identifier: MIT
from contextlib import contextmanager, redirect_stderr
import io
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'journal_check.py'))
SERVER_SAMPLE = runpy.run_path(str(HERE / 'test_server_check.py'))['transcript']
CLOUD_SAMPLE = runpy.run_path(str(HERE / 'test_cloud_check.py'))['transcript']
PATH = b'/var/log/journal/abcdef0123456789abcdef0123456789/system.journal'
ARCHIVE = PATH.replace(b'system.journal',
                       b'system@abcdef0123456789abcdef0123456789-0000000000000001-0000000000000002.journal')
PREVIOUS, CURRENT = '1234567890abcdef1234567890abcdef', '0123456789abcdef0123456789abcdef'


def transcript(probe=CHECK['PROBE']):
    return b'\r\n'.join([
        f"[    0.000000] Linux version {CHECK['REF'].LINUX_VERSION} (builder)".encode(),
        b'KERUBA-JOURNAL-MOUNTED-READ-ONLY',
        b'KERUBA-JOURNAL-FILE: ' + PATH,
        b'KERUBA-JOURNAL-VERIFY-BEGIN',
        b'PASS: ' + PATH,
        b'KERUBA-JOURNAL-VERIFY-END',
        b'KERUBA-JOURNAL-ENTRIES-BEGIN',
        probe,
        b'Journal stopped',
        b'KERUBA-JOURNAL-ENTRIES-END',
        b'KERUBA-JOURNAL-UNMOUNTED',
        b'KERUBA-JOURNAL-STATUS:0',
        b'[    4.000000] reboot: Power down',
    ])


def event(boot, identifier, message, **fields):
    return json.dumps({'_BOOT_ID': boot, 'SYSLOG_IDENTIFIER': identifier, 'MESSAGE': message, **fields}).encode()


def handoff_transcript(python=b'Linux 6.12.121-keruba', *, archives=(ARCHIVE,)):
    prefix = CHECK['PREFIX']
    lines = [f"[    0.000000] Linux version {CHECK['REF'].LINUX_VERSION} (builder)".encode(),
             prefix + b'MOUNTED-READ-ONLY']
    files = [PATH, *archives]
    lines.extend(CHECK['FILE'] + file for file in files)
    lines.append(prefix + b'VERIFY-BEGIN')
    lines.extend(b'PASS: ' + file for file in reversed(files))
    lines.append(prefix + b'VERIFY-END')
    # The second boot can be enumerated before the first when the clock moves backwards.
    for boot in (CURRENT, PREVIOUS):
        lines.append(CHECK['BOOT_BEGIN'] + boot.encode())
        lines.append(event(boot, 'keruba-check', CHECK['CLOUD_PROBE'].decode()))
        if boot == CURRENT:
            lines.append(event(boot, 'keruba-example', python.decode(), _SYSTEMD_UNIT='keruba-example.service'))
        lines.append(event(boot, 'systemd-journald', 'Journal stopped'))
        lines.append(CHECK['BOOT_END'] + boot.encode())
    lines.extend([prefix + b'UNMOUNTED', prefix + b'STATUS:0', b'[    4.000000] reboot: Power down'])
    return b'\r\n'.join(lines)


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


@contextmanager
def cloud_fixture(root, *, python=True):
    cloud = CHECK['CLOUD']
    disk_fixture = cloud['CLOUD']
    digest = disk_fixture['sha']
    qemu = root / 'qemu'
    pristine = root / 'pristine.img'
    qemu.write_bytes(b'fixture qemu')
    pristine.write_bytes(b'pristine cloud disk')
    before = digest(pristine)
    systems, counts = list(cloud['SYSTEMS']), list(cloud['COUNTS'])
    machine = {'schema': cloud['SCHEMA'], 'qemu': str(qemu), 'qemu_sha256': digest(qemu), 'systems': systems,
               'cpus': counts, 'python': python}
    CHECK['write_json'](root / 'machine.json', machine)
    kernels, boots = {}, []
    for system in systems:
        kernel = root / f'{system}.Image'
        kernel.write_bytes(system.encode())
        kernels[system] = digest(kernel)
        for cpus in counts:
            case = root / f'{cpus}cpu-{system}'
            case.mkdir()
            serial = case / 'serial.bin'
            disk = case / 'root.img'
            disk.write_bytes(case.name.encode())
            raw = CLOUD_SAMPLE(system, cpus, python)
            serial.write_bytes(raw)
            (case / 'stdin.bin').write_bytes(b''.join(data for _, data in cloud['drive'](python)))
            (case / 'status.json').write_bytes(b'0\n')
            (case / 'qemu-stderr.bin').write_bytes(b'')
            command = cloud['SYSTEMD_CONSOLE']['command'](str(qemu), kernel, disk, cpus, cloud=True)
            CHECK['write_json'](case / 'launch.json', {'argv': command, 'before': before})
            boots.append({'case': case.name, 'system': system, 'cpus': cpus, 'before': before,
                          'after': digest(disk), 'serial_sha256': digest(serial),
                          'e2fsck': 'cloudimg-rootfs: 100/65536 files, 1000/524288 blocks',
                          **cloud['check_serial'](raw, system, cpus, python)})
    report = {'schema': cloud['SCHEMA'], 'partial': False, 'systems': systems, 'cpus': counts,
              'disk_sha256': before, 'kernels': kernels, 'qemu_sha256': digest(qemu),
              'python': python, 'boots': boots}
    CHECK['write_json'](root / 'result.json', report)
    with (patch.dict(disk_fixture, DISK_SHA=before),
          patch.object(CHECK['REF'], 'LINUX_IMAGE_SHA', kernels['linux'])):
        yield report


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

    def test_cloud_probe_is_exact_unique_and_before_shutdown(self):
        marker = CHECK['CLOUD_PROBE']
        self.assertEqual(marker, b'Keruba Ubuntu Server journal check')
        raw = transcript(marker)
        self.assertEqual(CHECK['check_serial'](raw, marker), PATH.decode())
        for test, message in (
            (transcript(), 'exact Ubuntu Server probe'),
            (raw.replace(marker, b'prefix ' + marker), 'exact Ubuntu Server probe'),
            (raw.replace(marker, b'Keruba Ubuntu\r Server journal check'), 'exact Ubuntu Server probe'),
            (raw.replace(marker, marker + b'\r\n' + marker), 'exact Ubuntu Server probe'),
            (raw.replace(marker + b'\r\nJournal stopped', b'Journal stopped\r\n' + marker),
             'out-of-order journal shutdown'),
            (raw.replace(b'PASS: ', b'FAIL: '), 'single PASS'),
        ):
            with self.subTest(message=message), self.assertRaisesRegex(ValueError, message):
                CHECK['check_serial'](test, marker)

    def test_handoff_checks_both_boot_ids_and_all_system_journal_paths(self):
        second_archive = ARCHIVE.replace(b'0000000000000002.journal', b'0000000000000003.journal')
        cases = (b'Linux 6.12.121', ()), (b'Linux 6.12.121-keruba', (ARCHIVE, second_archive))
        for identity, archives in cases:
            with self.subTest(identity=identity):
                observation = CHECK['check_handoff_serial'](handoff_transcript(identity, archives=archives),
                                                            PREVIOUS, CURRENT, identity)
                self.assertEqual(observation, {'journal': PATH.decode(),
                                               'rotated_journals': [path.decode() for path in archives],
                                               'previous_boot': PREVIOUS, 'current_boot': CURRENT,
                                               'python': identity.decode()})

    def test_handoff_rejects_unverified_files_or_wrong_boot_observations(self):
        identity = b'Linux 6.12.121-keruba'
        raw = handoff_transcript(identity)
        marker = event(PREVIOUS, 'keruba-check', CHECK['CLOUD_PROBE'].decode())
        stopped = event(PREVIOUS, 'systemd-journald', 'Journal stopped')
        service = event(CURRENT, 'keruba-example', identity.decode(), _SYSTEMD_UNIT='keruba-example.service')
        for candidate, message in (
            (raw.replace(b'PASS: ' + ARCHIVE, b'PASS: ' + PATH), 'single PASS'),
            (raw.replace(ARCHIVE, ARCHIVE.replace(b'/journal/', b'/other/')), 'rotated system journal path'),
            (raw.replace(CHECK['FILE'] + ARCHIVE, CHECK['FILE'] + PATH), 'repeated rotated system journal path'),
            (raw.replace(CHECK['BOOT_BEGIN'] + PREVIOUS.encode(), CHECK['BOOT_BEGIN'] + CURRENT.encode()),
             'two recorded handoff boot IDs'),
            (raw.replace(marker, marker.replace(PREVIOUS.encode(), CURRENT.encode())), 'record boot ID'),
            (raw.replace(marker, marker + b'\r\n' + marker), 'keruba-check marker'),
            (raw.replace(marker, marker.replace(b'keruba-check', b'other')), 'keruba-check marker'),
            (raw.replace(marker + b'\r\n' + stopped, stopped + b'\r\n' + marker), 'out-of-order journal shutdown'),
            (raw.replace(service, service + b'\r\n' + service), 'Python systemd service message'),
            (raw.replace(service, service.replace(identity, b'Linux 6.12.121')), 'Python systemd service message'),
            (raw.replace(service, service.replace(b'keruba-example.service', b'wrong.service')),
             'Python systemd service message'),
            (raw.replace(marker, marker + b'\r\n' + service.replace(CURRENT.encode(), PREVIOUS.encode())),
             'unexpected Python service in previous boot'),
        ):
            with self.subTest(message=message), self.assertRaisesRegex(ValueError, message):
                CHECK['check_handoff_serial'](candidate, PREVIOUS, CURRENT, identity)

    def test_handoff_cli_requires_cloud_run(self):
        with redirect_stderr(io.StringIO()) as stderr, self.assertRaises(SystemExit) as error:
            CHECK['main'](['out', '--disk', 'root.img', '--handoff-run', 'handoff'])
        self.assertEqual(error.exception.code, 2)
        self.assertIn('--handoff-run requires --cloud-run', stderr.getvalue())

    def test_handoff_cli_revalidates_then_checks_the_copied_disk(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            cloud, handoff, out = (root / name for name in ('cloud', 'handoff', 'journals'))
            cloud.mkdir()
            case = '1cpu-linux-to-keruba'
            source = handoff / case / 'root.img'
            source.parent.mkdir(parents=True)
            source.write_bytes(b'post-handoff fixture')
            digest = CHECK['sha'](source)
            qemu, kernel = root / 'qemu', root / 'linux.Image'
            qemu.write_bytes(b'fixture qemu')
            kernel.write_bytes(b'fixture kernel')

            def retained(directory, cloud_run, executable):
                self.assertEqual((directory, cloud_run, executable), (handoff, cloud, str(qemu)))
                self.assertFalse(out.exists())
                return handoff, [(case, source, digest, PREVIOUS, CURRENT, b'Linux 6.12.121-keruba')]

            def initramfs(_busybox, *, handoff):
                self.assertTrue(handoff)
                return b'fixture initramfs'

            def boot(command, _timeout, work):
                flags = json.loads(command[command.index('-blockdev') + 1])
                self.assertTrue(flags['read-only'])
                self.assertTrue(flags['file']['read-only'])
                copy = Path(flags['file']['filename'])
                self.assertEqual(copy, work / 'journal.img')
                self.assertEqual(copy.read_bytes(), source.read_bytes())
                raw = handoff_transcript()
                (work / 'serial.bin').write_bytes(raw)
                return raw, b'', 0

            with (patch.object(runpy, 'run_path', return_value={'retained_handoff_inputs': retained}) as load,
                  patch.dict(CHECK['run'].__globals__, initramfs=initramfs),
                  patch.dict(CHECK['CONSOLE'], qemu_binary=lambda _: str(qemu), linux_image=lambda _: kernel),
                  patch.dict(CHECK['SMOKE'], boot=boot)):
                CHECK['main']([str(out), '--cloud-run', str(cloud), '--handoff-run', str(handoff),
                               '--qemu', str(qemu)])
            load.assert_called_once_with(str(HERE / 'cloud_handoff.py'))
            report = json.loads((out / 'result.json').read_text())
            self.assertEqual((report['cloud_run'], report['handoff_run']), (str(cloud), str(handoff)))
            journal, = report['journals']
            self.assertEqual((journal['case'], journal['previous_boot'], journal['current_boot']),
                             (case, PREVIOUS, CURRENT))
            self.assertEqual(journal['python'], 'Linux 6.12.121-keruba')
            self.assertEqual(journal['rotated_journals'], [ARCHIVE.decode()])
            self.assertEqual(journal['source_after_sha256'], journal['verifier_after_sha256'])
            self.assertEqual(journal['source_after_sha256'], digest)

    def test_cloud_requires_a_complete_pair_and_matching_manifest(self):
        for edit, message in (
            ({'partial': True}, 'complete Ubuntu cloud run'),
            ({'cpus': [1]}, 'both kernels at both CPU counts'),
            ({'cpus': [True, 4]}, 'both kernels at both CPU counts'),
            ({'python': False}, 'matching Python selection'),
            ({'qemu_sha256': 'other'}, 'QEMU executable digest changed'),
            ({'disk_sha256': 'other'}, 'pristine disk digest changed'),
            ({'kernels': {'linux': 'other'}}, 'kernel image digest changed'),
            ({'boots': []}, 'missing Ubuntu cloud boots'),
        ):
            with self.subTest(edit=edit), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp).resolve()
                with cloud_fixture(root) as report:
                    report.update(edit)
                    CHECK['write_json'](root / 'result.json', report)
                    with self.assertRaisesRegex(ValueError, message):
                        CHECK['retained_cloud_inputs'](root)

    def test_cloud_rechecks_all_saved_evidence(self):
        for relative, replacement, message in (
            ('qemu', b'other', 'QEMU executable digest changed'),
            ('linux.Image', b'other', 'kernel image digest changed'),
            ('keruba.Image', b'other', 'kernel image digest changed'),
            ('pristine.img', b'other', 'pristine disk digest changed'),
            ('1cpu-linux/launch.json', b'{}', 'wrong QEMU command'),
            ('4cpu-linux/stdin.bin', b'other', 'wrong serial input'),
            ('1cpu-keruba/status.json', b'1\n', 'QEMU failed'),
            ('4cpu-keruba/qemu-stderr.bin', b'other', 'QEMU failed'),
            ('4cpu-keruba/serial.bin', b'other', 'serial digest changed'),
            ('4cpu-keruba/root.img', b'other', 'post-shutdown disk digest changed'),
        ):
            with self.subTest(relative=relative), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp).resolve()
                with cloud_fixture(root, python=False):
                    (root / relative).write_bytes(replacement)
                    with self.assertRaisesRegex(ValueError, message):
                        CHECK['retained_cloud_inputs'](root)

    def test_cloud_revalidates_serial_with_the_correct_cpus_and_records_observations(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            with cloud_fixture(root) as report:
                run, inputs = CHECK['retained_cloud_inputs'](root)
                self.assertEqual(run, root)
                self.assertEqual(inputs, [
                    (boot['case'], root / boot['case'] / 'root.img', boot['after'])
                    for boot in report['boots']
                ])
                boot = report['boots'][-1]
                boot['observations'][-1] = 'wrong'
                CHECK['write_json'](root / 'result.json', report)
                with self.assertRaisesRegex(ValueError, 'observations differ'):
                    CHECK['retained_cloud_inputs'](root)
                boot['observations'][-1] = 'END'
                serial = root / boot['case'] / 'serial.bin'
                serial.write_bytes(CLOUD_SAMPLE('keruba', 1, True))
                boot['serial_sha256'] = CHECK['CLOUD']['CLOUD']['sha'](serial)
                CHECK['write_json'](root / 'result.json', report)
                with self.assertRaisesRegex(ValueError, 'Keruba CPU count'):
                    CHECK['retained_cloud_inputs'](root)

    def test_cloud_cli_verifies_four_journals_with_pinned_readonly_command(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = (Path(tmp) / 'retained').resolve()
            root.mkdir()
            out = root.parent / 'journals'

            def initramfs(_busybox, *, handoff):
                self.assertFalse(handoff)
                return b'fixture initramfs'

            def boot(command, _timeout, work):
                flags = json.loads(command[command.index('-blockdev') + 1])
                self.assertTrue(flags['read-only'])
                self.assertTrue(flags['file']['read-only'])
                self.assertEqual(Path(flags['file']['filename']), work / 'journal.img')
                raw = transcript(CHECK['CLOUD_PROBE'])
                (work / 'serial.bin').write_bytes(raw)
                return raw, b'', 0

            with (cloud_fixture(root) as report,
                  patch.dict(CHECK['run'].__globals__, initramfs=initramfs),
                  patch.dict(CHECK['CONSOLE'], qemu_binary=lambda _: str(root / 'qemu'),
                             linux_image=lambda _: root / 'linux.Image'),
                  patch.dict(CHECK['SMOKE'], boot=boot)):
                CHECK['main']([str(out), '--cloud-run', str(root)])
            verified = json.loads((out / 'result.json').read_text())
            self.assertEqual(verified['cloud_run'], str(root))
            self.assertEqual([result['case'] for result in verified['journals']],
                             [boot['case'] for boot in report['boots']])
            self.assertTrue(all(result['journal'] == PATH.decode() for result in verified['journals']))

    def test_review_replays_the_record_without_booting_or_writing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            out, disk = root / 'journals', root / 'root.img'
            qemu, kernel, busybox = (root / name for name in ('qemu', 'Image', 'busybox'))
            for file in (disk, qemu, kernel, busybox):
                file.write_bytes(file.name.encode())
            args = [str(out), '--disk', str(disk), '--busybox', str(busybox), '--linux-image', str(kernel)]
            case = out / 'input-1'

            def boot(command, timeout, work):
                (work / 'serial.bin').write_bytes(transcript())
                (work / 'qemu-stderr.bin').write_bytes(b'')
                return transcript(), b'', 0

            with (patch.dict(CHECK['CONSOLE'], qemu_binary=lambda _: str(qemu)),
                  patch.object(CHECK['REF'], 'LINUX_IMAGE_SHA', CHECK['sha'](kernel)),
                  patch.dict(CHECK['EXT4'], BUSYBOX_SHA256=CHECK['sha'](busybox)),
                  patch.dict(CHECK['SMOKE'], boot=boot)):
                CHECK['main'](args)
                kernel.unlink()  # A review uses the retained copy of the pinned Linux image.
                files = {p: p.stat().st_mtime_ns for p in out.rglob('*')}
                with patch.dict(CHECK['SMOKE'], boot=lambda *_: self.fail('review started a VM')):
                    CHECK['main']([*args, '--review'])
                    self.assertEqual(files, {p: p.stat().st_mtime_ns for p in out.rglob('*')})
                    for path, changed, message in (
                        (out / 'linux.Image', b'other kernel', 'kernel'),
                        (out / 'verify.cpio', b'other init', 'initramfs'),
                        (case / 'launch.json', b'{}', 'command'),
                        (case / 'status.json', b'1\n', 'QEMU'),
                        (case / 'qemu-stderr.bin', b'error', 'QEMU'),
                        (case / 'journal.img', b'other contents', 'disk digest'),
                        (case / 'serial.bin', transcript().replace(b'PASS:', b'ERROR:'), 'single PASS'),
                        (case / 'serial.bin', transcript() + b'\r\n', 'record changed'),
                        (out / 'result.json', b'{}', 'record changed'),
                    ):
                        with self.subTest(file=path.name, message=message):
                            before = path.read_bytes()
                            path.write_bytes(changed)
                            try:
                                with redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit) as error:
                                    CHECK['main']([*args, '--review'])
                                self.assertEqual(error.exception.code, 1)
                                self.assertIn(message, err.getvalue())
                                self.assertEqual(path.read_bytes(), changed)
                            finally:
                                path.write_bytes(before)
                    copy = case / 'journal.img'
                    copy.unlink()
                    copy.hardlink_to(disk)
                    with redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit):
                        CHECK['main']([*args, '--review'])
                    self.assertIn('aliases its source', err.getvalue())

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
