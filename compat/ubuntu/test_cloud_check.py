# SPDX-License-Identifier: MIT
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import Mock, patch

CHECK = runpy.run_path(str(Path(__file__).with_name('cloud_check.py')))
WORK = Path(__file__).resolve().parents[2] / 'target/integration'


def transcript(system='linux', cpus=1, python=False, *, legacy=False):
    if system == 'linux':
        uname = 'Linux aarch64' if legacy else 'Linux 6.12.121 aarch64'
        before = [f"[    0.000000] Linux version {CHECK['REF'].LINUX_VERSION} (builder)",
                  f"[    0.040000] smp: Brought up 1 node, {cpus} CPU{'s' if cpus > 1 else ''}",
                  '[    0.060000] Run /sbin/init as init process']
        after = ['[    6.080000] reboot: Power down']
    else:
        uname = 'Keruba aarch64' if legacy else 'Linux 6.12.121-keruba aarch64'
        before = ['Keruba EL0 /sbin/init entry=0x401000']
        after = ['Keruba power down']
        if cpus > 1:
            before.append(f'Keruba SMP online={cpus}')
            after[:0] = ['Keruba SMP outstanding_at_stop=0', f'Keruba SMP parked={cpus - 1} migrations=1']
    startup = [
        f"\x1bP+q6E616D65\x1b\\\x1b[0Ksystemd {CHECK['SYSTEMD_VERSION']} running in system mode (+PAM)",
        '[  OK  ] Started systemd-journald.service - Journal Service.',
        'Failed to open optional device, ignoring: Function not implemented',
        '[  OK  ] Started keruba-console.service - In…untu Bash on the Local VM Console.',
        "ubuntu# echo 'CLOUD-CHECK BEGIN'",
    ]
    probe = [
        '\x1b[?2004l\rCLOUD-CHECK BEGIN', 'CLOUD-CHECK shell=interactive-tty-root',
        'CLOUD-CHECK release=Ubuntu 26.04.1 LTS', 'CLOUD-CHECK pid1=systemd', f'CLOUD-CHECK uname={uname}',
        'CLOUD-CHECK journal=active', 'CLOUD-CHECK ssh=masked-inactive', 'CLOUD-CHECK cloud-init=disabled',
        'CLOUD-CHECK packages=614', f"CLOUD-CHECK package=python3 installed {CHECK['PYTHON_VERSION']}",
        f"CLOUD-CHECK package=systemd installed {CHECK['SYSTEMD_VERSION']}", 'CLOUD-CHECK job-control=ok',
    ]
    if not legacy:
        probe.extend(['CLOUD-CHECK system=running', 'CLOUD-CHECK journal=synced',
                      'CLOUD-CHECK linker-cache=icu,python'])
    if python:
        probe.append('CLOUD-CHECK python=42')
        if not legacy:
            probe.extend([f'CLOUD-CHECK runtime=3.14.4 {uname.removesuffix(" aarch64")} [255]',
                          'CLOUD-CHECK shared=33163072 7f454c46 True'])
    probe.append('CLOUD-CHECK END')
    shutdown = ['keruba-console.service: Deactivated successfully.',
                '[  OK  ] Reached target poweroff.target - System Power Off.',
                '\x1b]3008;end=abcd\x1b\\Syncing filesystems and block devices.',
                "Remounting '/' read-only with options ''.", 'All filesystems unmounted.', 'Powering off.']
    return '\r\n'.join([*before, *startup, *probe, *shutdown, *after, '']).encode()


class FullUbuntuServerCheck(unittest.TestCase):
    def test_stock_userspace_and_shutdown_on_both_systems(self):
        for system in ('linux', 'keruba'):
            for cpus in (1, 4):
                with self.subTest(system=system, cpus=cpus):
                    result = CHECK['check_serial'](transcript(system, cpus), system, cpus)
                    self.assertIn('packages=614', result['observations'])
                    self.assertEqual(result['warnings'], ['Failed to open optional device, ignoring: Function not implemented'])

    def test_rejects_wrong_or_missing_shell_observations(self):
        raw = transcript()
        for mark in (b'Ubuntu 26.04.1 LTS', b'pid1=systemd', b'uname=Linux 6.12.121 aarch64', b'journal=active',
                     b'packages=614', b'package=systemd installed', b'package=python3 installed',
                     b'ssh=masked-inactive', b'cloud-init=disabled', b'job-control=ok'):
            with self.subTest(mark=mark), self.assertRaisesRegex(ValueError, 'wrong full Server observations'):
                CHECK['check_serial'](raw.replace(mark, b'wrong'), 'linux', 1)
        with self.assertRaisesRegex(ValueError, 'wrong full Server observations'):
            duplicate = raw.replace(b'CLOUD-CHECK END', b'CLOUD-CHECK packages=614\r\nCLOUD-CHECK END')
            CHECK['check_serial'](duplicate, 'linux', 1)

    def test_linux_compatibility_identity_and_runtime_are_distinct_from_reference_linux(self):
        raw = transcript('keruba', 4, True)
        for tag in (b'6.12.121-keruba', b'system=running', b'journal=synced', b'linker-cache=icu,python',
                    b'3.14.4 Linux', b'[255]', b'33163072', b'7f454c46', b'True'):
            with self.subTest(tag=tag), self.assertRaisesRegex(ValueError, 'wrong full Server observations'):
                CHECK['check_serial'](raw.replace(tag, b'wrong', 1), 'keruba', 4, True)
        old = transcript('keruba', 4, True, legacy=True)
        CHECK['check_serial'](old, 'keruba', 4, True, legacy=True)
        with self.assertRaisesRegex(ValueError, 'wrong full Server observations'):
            CHECK['check_serial'](old, 'keruba', 4, True)
        commands = b''.join(data for _, data in CHECK['drive'](True))
        self.assertEqual(commands.count(CHECK['JOURNAL_MESSAGE']), 1)
        self.assertIn(b'uname -srm', commands)
        self.assertIn(b'/proc/sys/kernel/osrelease', commands)

    def test_python_is_an_independent_probe(self):
        enabled = CHECK['drive'](True)
        disabled = CHECK['drive'](False)
        self.assertEqual(len(enabled), len(disabled) + 3)
        self.assertIn(CHECK['PYTHON'] + b'\n', [command for _, command in enabled])
        self.assertEqual(enabled[-1][1], b'exit 0\n')
        CHECK['check_serial'](transcript(python=True), 'linux', 1, python=True)
        for raw, requested in ((transcript(python=True), False), (transcript(), True)):
            with self.assertRaisesRegex(ValueError, 'wrong full Server observations'):
                CHECK['check_serial'](raw, 'linux', 1, python=requested)

    def test_rejects_failed_required_service_and_unclean_shutdown(self):
        check = CHECK['check_serial']
        for mark, problem in ((b'Started systemd-journald.service', 'journal service start'),
                              (b'Deactivated successfully.', 'console did not exit successfully'),
                              (b'All filesystems unmounted.', 'incomplete root filesystem shutdown'),
                              (b'Powering off.', 'missing or duplicated systemd shutdown'),
                              (b'reboot: Power down', 'incomplete pinned Linux boot or shutdown')):
            with self.subTest(mark=mark), self.assertRaisesRegex(ValueError, problem):
                check(transcript().replace(mark, b'broken'), 'linux', 1)
        duplicate = b'keruba-console.service: Main process exited, code=exited, status=2/INVALIDARGUMENT\r\n'
        with self.assertRaisesRegex(ValueError, 'journal or console service reported a failure'):
            check(transcript().replace(b'keruba-console.service: Deactivated', duplicate + b'keruba-console.service: Deactivated'),
                  'linux', 1)
        with self.assertRaisesRegex(ValueError, 'Linux CPU count'):
            check(transcript(), 'linux', 4)
        with self.assertRaisesRegex(ValueError, 'Keruba SMP shutdown'):
            check(transcript('keruba', 4).replace(b'parked=3', b'parked=2'), 'keruba', 4)

    def test_pre_drain_workers_are_counted_before_the_final_park_record(self):
        raw = transcript('keruba', 4)
        check = CHECK['check_serial']
        stop = b'Keruba SMP outstanding_at_stop=0'
        for count in b'0123':
            check(raw.replace(stop, stop[:-1] + bytes([count])), 'keruba', 4)
        for bad in (b'', stop[:-1] + b'4', stop + b'\r\n' + stop,
                    b'Keruba SMP parked=3 migrations=1\r\n' + stop):
            with self.assertRaisesRegex(ValueError, 'incomplete Keruba SMP shutdown'):
                check(raw.replace(stop, bad), 'keruba', 4)

    def test_case_rechecks_input_and_invokes_direct_cloud_fsck(self):
        globals_ = CHECK['boot_case'].__globals__
        cloud = globals_['CLOUD']
        smoke = globals_['SMOKE']

        def copy(output, source):
            output.write_bytes(source.read_bytes())
            return 'before-pin'

        def boot(command, timeout, out, drive):
            self.assertEqual(timeout, 1800)
            self.assertEqual(drive, requests)
            (out / 'serial.bin').write_bytes(transcript(python=True))
            (out / 'qemu-stderr.bin').write_bytes(b'')
            return b'', b'', 0

        WORK.mkdir(parents=True, exist_ok=True)
        with (tempfile.TemporaryDirectory(dir=WORK) as folder,
              patch.dict(cloud, prepare_disk=copy, check=Mock(return_value='cloudimg-rootfs: files, blocks\n')),
              patch.dict(smoke, boot=boot)):
            work = Path(folder)
            pristine = work / 'pristine.img'
            pristine.write_bytes(b'original disk')
            case = work / '1cpu-linux'
            command = ['/qemu', '-kernel', 'linux.Image']
            requests = CHECK['drive'](True)
            CHECK['boot_case'](case, pristine, command, 1800, requests)
            result = CHECK['inspect_case'](case, command, 'before-pin', 'linux', 1, True, requests)
            self.assertIn('python=42', result['observations'])
            cloud['check'].assert_called_once_with(case / 'root.img')
            self.assertEqual(pristine.read_bytes(), b'original disk')
            (case / 'stdin.bin').write_bytes(b'wrong probe')
            with self.assertRaisesRegex(ValueError, 'wrong serial input'):
                CHECK['inspect_case'](case, command, 'before-pin', 'linux', 1, True, requests)


if __name__ == '__main__':
    unittest.main()
