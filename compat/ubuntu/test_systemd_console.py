# SPDX-License-Identifier: MIT
from contextlib import redirect_stderr
import hashlib
import io
import json
from pathlib import Path
import runpy
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import Mock, patch

SYSTEMD = runpy.run_path(str(Path(__file__).with_name('systemd_console.py')))
BASE, SERVER, CONSOLE = (SYSTEMD[name] for name in ('BASE', 'SERVER', 'CONSOLE'))
WORK = SYSTEMD['WORK']
BASE_FILES = ('usr/bin/bash', 'usr/bin/dash', 'usr/lib/aarch64-linux-gnu/libc.so.6', 'var/lib/dpkg/status')
SERVER_FILES = ('usr/lib/systemd/systemd', 'usr/lib/systemd/systemd-executor', 'usr/lib/systemd/systemd-journald')


class UbuntuSystemdConsole(unittest.TestCase):
    def setUp(self):
        WORK.mkdir(parents=True, exist_ok=True)
        directory = tempfile.TemporaryDirectory(dir=WORK)
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)

    def test_bad_archive_and_existing_disk_are_untouched(self):
        create = SYSTEMD['create']
        archive = self.work / 'base.tar.gz'
        archive.write_bytes(b'corrupt')
        disk = self.work / 'root.img'
        with patch('urllib.request.urlopen') as url, patch('subprocess.run') as formatter:
            with self.assertRaisesRegex(ValueError, 'SHA-256 mismatch'):
                create(disk, archive)
            self.assertFalse(disk.exists())
            good_base = self.work / 'empty-base.tar.gz'
            with tarfile.open(good_base, 'w:gz'):
                pass
            with patch.dict(BASE, SHA256=CONSOLE['sha'](good_base)):
                with self.assertRaisesRegex(ValueError, 'Ubuntu Server archive SHA-256 mismatch'):
                    create(disk, good_base, archive)
            self.assertFalse(disk.exists())
            disk.write_bytes(b'keep me')
            with self.assertRaises(FileExistsError):
                create(disk, archive)
            self.assertEqual(disk.read_bytes(), b'keep me')
            self.assertEqual(archive.read_bytes(), b'corrupt')
            formatter.assert_not_called()
            url.assert_not_called()

    def test_pristine_copy_requires_pin_and_preserves_source(self):
        prepare = SYSTEMD['prepare_disk']
        source, output = self.work / 'source.img', self.work / 'private.img'
        source.write_bytes(b'pristine')
        digest = hashlib.sha256(b'pristine').hexdigest()
        with patch.dict(SYSTEMD['_publish'].__globals__, DISK_SHA=digest):
            self.assertEqual(prepare(output, source), digest)
            output.write_bytes(b'guest changes')
            self.assertEqual(source.read_bytes(), b'pristine')
            rejected = self.work / 'wrong.img'
            with self.assertRaisesRegex(ValueError, 'expected the pristine Ubuntu systemd console disk'):
                prepare(rejected, output)
            self.assertFalse(rejected.exists())

    def test_console_places_only_its_disposable_copy_in_the_requested_directory(self):
        source = self.work / 'pinned.img'
        source.write_bytes(b'pristine')
        location = self.work / 'guest disks'
        location.mkdir()
        marker = location / 'keep'
        marker.write_bytes(b'unrelated')

        def launch(command, **kwargs):
            drive = json.loads(command[command.index('-blockdev') + 1])
            disk = Path(drive['file']['filename'])
            self.assertEqual(disk.parent.parent, expected.resolve())
            self.assertEqual(disk.read_bytes(), b'pristine')
            disk.write_bytes(b'guest changes')
            self.assertEqual(source.read_bytes(), b'pristine')
            return 0

        for extra, expected in [([], WORK), (['--disk-dir', str(location)], location)]:
            with (self.subTest(location=expected), redirect_stderr(io.StringIO()),
                  patch.dict(CONSOLE, qemu_binary=lambda _: '/qemu', keruba_image=lambda _: Path('/Image')),
                  patch.dict(SYSTEMD['_publish'].__globals__, DISK_SHA=CONSOLE['sha'](source)),
                  patch.dict(CONSOLE['DISK']['SHELL'], bridge=launch)):
                self.assertEqual(SYSTEMD['main'](['run', '--disk', str(source), *extra]), 0)
                self.assertEqual(list(location.iterdir()), [marker])
                self.assertEqual(marker.read_bytes(), b'unrelated')
                self.assertEqual(source.read_bytes(), b'pristine')

    def test_console_never_falls_back_from_an_invalid_disk_directory(self):
        disk, missing = self.work / 'existing.img', self.work / 'missing'
        disk.write_bytes(b'keep')
        lookup = Mock()
        for directory, extra in [(missing, []), (disk, []), (self.work, ['--writable', str(disk)])]:
            with (self.subTest(directory=directory), patch.dict(CONSOLE, qemu_binary=lookup),
                  redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as exc):
                SYSTEMD['main'](['run', '--cloud', '--disk-dir', str(directory), *extra])
            self.assertEqual(exc.exception.code, 1)
        lookup.assert_not_called()
        self.assertFalse(missing.exists())
        self.assertEqual(disk.read_bytes(), b'keep')

    def test_writable_launch_uses_the_existing_image_and_restricted_qemu(self):
        disk = self.work / 'modified.img'
        disk.write_bytes(b'guest changes')
        bridge = Mock(return_value=0)
        with (patch.dict(CONSOLE, qemu_binary=lambda _: '/qemu', keruba_image=lambda _: Path('/Image')),
              patch.dict(CONSOLE['DISK']['SHELL'], bridge=bridge), redirect_stderr(io.StringIO())):
            self.assertEqual(SYSTEMD['main'](['run', '--writable', str(disk), '--cpus', '1']), 0)
        args, kwargs = bridge.call_args
        command = args[0]
        drive = json.loads(command[command.index('-blockdev') + 1])
        self.assertEqual(drive['file']['filename'], str(disk.resolve()))
        self.assertEqual(command[command.index('-netdev') + 1], 'user,id=net0,restrict=on,ipv6=off')
        self.assertEqual(command[command.index('-smp') + 1], '1')
        self.assertIn('virtio-rng-device,rng=rng0', command)
        self.assertNotIn('-snapshot', command)
        self.assertEqual(kwargs['prompts'], (b'ubuntu# ',))

    def test_server_console_uses_server_profile_and_local_target(self):
        disk = self.work / 'cloud.img'
        disk.write_bytes(b'existing disk')
        kernel, bridge = Mock(return_value=Path('/Image')), Mock(return_value=0)
        with (patch.dict(CONSOLE, qemu_binary=lambda _: '/qemu', keruba_image=kernel),
              patch.dict(CONSOLE['DISK']['SHELL'], bridge=bridge), redirect_stderr(io.StringIO())):
            self.assertEqual(SYSTEMD['main'](['run', '--cloud', '--writable', str(disk)]), 0)
        kernel.assert_called_once_with(None, server_root=True)
        argv = bridge.call_args.args[0]
        drive = json.loads(argv[argv.index('-blockdev') + 1])
        self.assertEqual(drive['file']['filename'], str(disk.resolve()))
        self.assertEqual(argv[argv.index('-smp') + 1], '4')
        self.assertEqual(argv[argv.index('-netdev') + 1], 'user,id=net0,restrict=on,ipv6=off')
        self.assertNotIn('-initrd', argv)
        parameters = argv[argv.index('-append') + 1].split()
        for value in ('root=/dev/vda', 'init=/sbin/init', 'systemd.unit=keruba-console.target',
                      'cloud-init=disabled', 'systemd.mask=ssh.socket', 'systemd.mask=ssh.service',
                      'systemd.mask=systemd-networkd-wait-online.service'):
            self.assertEqual(parameters.count(value), 1)
        self.assertEqual(disk.read_bytes(), b'existing disk')

    def test_server_kernel_build_is_independent_of_small_profile(self):
        image = self.work / 'Image'
        image.touch()
        with patch('subprocess.check_output', return_value=str(image)) as build:
            for server, expected in [(True, '--server-root'), (False, '--large-root')]:
                self.assertEqual(CONSOLE['keruba_image'](server_root=server), image)
                self.assertEqual(build.call_args.args[0],
                                 ['bash', 'scripts/linux_build.sh', '--network', expected])

    @unittest.skipUnless(BASE['ARCHIVE'].is_file() and SERVER['ARCHIVE'].is_file(),
                         'requires the pinned Ubuntu Base and Server archives')
    def test_reproducible_offline_image_preserves_base_and_stock_systemd(self):
        create = SYSTEMD['create']
        image, repeat = self.work / 'root.img', self.work / 'repeat.img'
        with patch('urllib.request.urlopen') as url:
            self.assertEqual(create(image), SYSTEMD['DISK_SHA'])
            self.assertEqual(create(repeat), SYSTEMD['DISK_SHA'])
            url.assert_not_called()
        self.assertEqual(image.stat().st_size, 256 << 20)
        self.assertEqual(CONSOLE['sha'](image), CONSOLE['sha'](repeat))

        paths = BASE_FILES + SERVER_FILES
        extract = 'set -eu\ncat > image\n' + '\n'.join(
            f"debugfs -R 'dump /{name} file-{index}' image\nsha256sum file-{index}"
            for index, name in enumerate(paths))
        with image.open('rb') as raw:
            result = subprocess.run(SYSTEMD['EXT4']['tools'](extract), stdin=raw,
                                    capture_output=True, text=True, check=True)
        actual = [line.split()[0] for line in result.stdout.splitlines()]
        with tarfile.open(BASE['ARCHIVE']) as archive:
            supplied = {entry.name.removeprefix('./'): entry for entry in archive}
            base = [hashlib.sha256(archive.extractfile(supplied[name]).read()).hexdigest() for name in BASE_FILES]
        server = {}
        with tarfile.open(SERVER['ARCHIVE'], 'r|xz') as archive:
            for member in archive:
                if member.name in SERVER_FILES:
                    server[member.name] = hashlib.sha256(archive.extractfile(member).read()).hexdigest()
        self.assertEqual(actual, base + [server[name] for name in SERVER_FILES])


if __name__ == '__main__':
    unittest.main()
