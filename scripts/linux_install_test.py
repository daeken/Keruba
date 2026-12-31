# SPDX-License-Identifier: MIT
"""Host-only guard and command checks for the BusyBox disk installer."""
from contextlib import ExitStack, redirect_stderr, redirect_stdout
from io import StringIO
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name('linux_install.py')
INSTALLER = runpy.run_path(str(SCRIPT))
MAIN = INSTALLER['main']
BOOT = INSTALLER['boot']
DRIVER = INSTALLER['DRIVER']


class InstallerTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.out = self.root / 'installed'
        self.args = ['--out', str(self.out)]
        stack = ExitStack()
        self.addCleanup(stack.close)
        stack.enter_context(redirect_stderr(StringIO()))
        stack.enter_context(redirect_stdout(StringIO()))

    def test_installed_binary_matches_the_selected_architecture(self):
        for digest in (INSTALLER['REF'].BUSYBOX_SHA, INSTALLER['X86']['BUSYBOX_SHA']):
            with self.subTest(digest=digest):
                check = INSTALLER['verify_commands'](digest)
                self.assertEqual([s for s in check if 'sha256sum' in s],
                                 [f"echo '{digest}  /bin/busybox' | sha256sum -c -"])

    def test_x86_root_uses_pci_and_no_initrd(self):
        command = DRIVER['fixture_command']('qemu', self.root / 'kernel.elf', None,
                                            self.root / 'disk.img', cpus=4, root=True,
                                            x86=True, accel='kvm')
        self.assertNotIn('-initrd', command)
        self.assertEqual(command[command.index('-accel') + 1], 'kvm')
        self.assertIn('root=/dev/vda', command[command.index('-append') + 1].split())
        self.assertTrue(any(item.startswith('virtio-blk-pci,') for item in command))

    def test_never_reuses_output(self):
        self.out.mkdir()
        disk = self.out / 'root.img'
        disk.write_bytes(b'existing')
        with self.assertRaises(SystemExit):
            MAIN(self.args)
        self.assertEqual(disk.read_bytes(), b'existing')
        self.assertEqual(list(self.out.iterdir()), [disk])

    def test_limits_before_creating_output(self):
        for key, value in [('--cpus', '0'), ('--cpus', '5'), ('--timeout', '0'),
                           ('--size-mib', '15'), ('--size-mib', '513')]:
            with self.subTest(key=key, value=value), self.assertRaises(SystemExit):
                MAIN(self.args + [key, value])
            self.assertFalse(self.out.exists())

    def test_rejects_wrong_busybox_before_build_or_format(self):
        binary = self.root / 'busybox'
        binary.write_bytes(b'wrong build')
        version = 'QEMU emulator version ' + INSTALLER['REF'].QEMU_VERSION
        with (patch.object(INSTALLER['shutil'], 'which', return_value='qemu'),
              patch.object(subprocess, 'check_output', return_value=version),
              patch.object(subprocess, 'run') as run):
            self.assertEqual(MAIN(self.args + ['--busybox', str(binary)]), 1)
            run.assert_not_called()
        manifest = json.loads((self.out / 'manifest.json').read_text())
        self.assertEqual(manifest['result'], 'failed')
        self.assertIn('BusyBox', manifest['detail'])
        self.assertFalse((self.out / 'root.img').exists())

    def test_only_installer_receives_an_initramfs(self):
        kernel = self.root / 'Image'
        disk = self.root / 'data, disk.img'
        for install, readonly in [(True, False), (False, False), (False, True)]:
            initrd = self.root / 'install.cpio' if install else None
            command = DRIVER['fixture_command']('qemu', kernel, initrd, disk, cpus=4,
                                                root=not install, readonly=readonly)
            self.assertEqual('-initrd' in command, install)
            args = command[command.index('-append') + 1].split()
            self.assertEqual('root=/dev/vda' in args, not install)
            if not install:
                self.assertIn('ro' if readonly else 'rw', args)
                self.assertIn('init=/sbin/init', args)
            device = json.loads(command[command.index('-blockdev') + 1])
            self.assertEqual(device['read-only'], readonly)
            self.assertEqual(device['file']['read-only'], readonly)
            self.assertEqual(device['file']['filename'], str(disk.resolve()))

    def test_does_not_accept_changed_read_only_disk(self):
        disk = self.root / 'root.img'
        disk.write_bytes(b'original')
        args = SimpleNamespace(out=self.root, cpus=4, qemu='qemu', timeout=1)

        def changed(command, steps, serial, stderr, timeout):
            serial.write_bytes(b'INSTALL-OK-linux\r\n')
            disk.write_bytes(b'changed')

        with (patch.object(INSTALLER['test_root'], 'boot', side_effect=changed),
              patch.object(INSTALLER['fixture'], 'check', return_value='checked'),
              self.assertRaisesRegex(RuntimeError, 'read-only boot changed')):
            BOOT(args, self.root / 'Image', 'linux', [], readonly=True)


    def test_archive_requires_a_linux_reference_before_creating_output(self):
        with self.assertRaises(SystemExit):
            MAIN(self.args + ['--check-archive'])
        self.assertFalse(self.out.exists())

    def archive_trial(self, *, skip_write=False, swap=False):
        kernel = self.root / 'keruba'
        linux = self.root / 'linux'
        source = self.root / 'root.img'
        for f in kernel, linux, source:
            f.write_bytes(f.name.encode())
        args = SimpleNamespace(out=self.root, cpus=4, qemu='qemu', linux_image=linux, timeout=1)
        result = {'root_sha256': INSTALLER['test_root'].digest(source)}
        calls = []

        def guest(command, steps, serial, stderr, timeout):
            stage = serial.name.removesuffix('.serial.log')
            self.assertNotIn('-initrd', command)
            device = json.loads(command[command.index('-blockdev') + 1])
            copy = Path(device['file']['filename'])
            self.assertEqual(copy, self.root.resolve() / 'archive' / 'root.img')
            self.assertFalse(copy.samefile(source))
            calls.append((command[command.index('-kernel') + 1], device['read-only']))
            if stage == 'linux-repack':
                self.assertIn('mount -n -t ext4 -o remount,ro /dev/vda /', steps)
            if not skip_write and not device['read-only']:
                copy.write_bytes(stage.encode())
            serial.write_bytes(f'INSTALL-OK-{stage}\r\n'.encode())

        def transition(trial, image, stage, steps, **kwargs):
            if swap and stage == 'keruba-deploy':
                (trial.out / 'root.img').write_bytes(b'changed')
            return BOOT(trial, image, stage, steps, **kwargs)

        run = INSTALLER['check_archive']
        with (patch.object(INSTALLER['test_root'], 'boot', side_effect=guest),
              patch.object(INSTALLER['fixture'], 'check', return_value='checked') as checker,
              patch.dict(run.__globals__, boot=transition)):
            run(args, kernel, result)
        self.assertEqual(checker.call_count, 4)
        self.assertEqual(source.read_bytes(), b'root.img')
        self.assertEqual(args.out, self.root)
        self.assertEqual(calls, [(str(kernel), False), (str(linux), False),
                                 (str(kernel), False), (str(linux), True)])
        verify = result['archive_boots']['linux-inspect']
        self.assertEqual(verify['before'], verify['after'])

    def test_archive_only_edits_a_separate_disk(self):
        self.archive_trial()

    def test_archive_fails_if_writable_disk_did_not_change(self):
        with self.assertRaisesRegex(RuntimeError, 'was not updated'):
            self.archive_trial(skip_write=True)

    def test_archive_fails_on_a_substitution_between_boots(self):
        with self.assertRaisesRegex(RuntimeError, 'changed between boots'):
            self.archive_trial(swap=True)


if __name__ == '__main__':
    unittest.main()
