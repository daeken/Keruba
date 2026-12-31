# SPDX-License-Identifier: MIT
from argparse import Namespace
import contextlib
import io
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import Mock, patch

CHECK = runpy.run_path(str(Path(__file__).with_name('base_check.py')))
GLOBALS = CHECK['run'].__globals__
PACKAGES = CHECK['PACKAGES']


def option(argv, name):
    return argv[argv.index(name) + 1]


def serial(system, cpus, phase):
    before = ['Keruba x86_64 / PVH 0x21e0', 'Keruba CPL3 /sbin/init entry=0x400100']
    after = ['Keruba power down']
    if system == 'linux':
        release = '6.12.121'
        count = f'{cpus} CPU' + ('s' if cpus > 1 else '')
        before = [f'[    0.040] smp: Brought up 1 node, {count}',
                  '[    0.061] Run /sbin/init as init process']
        after = ['[    1.122] EXT4-fs (vda): re-mounted abc123 ro.', '[    1.124] reboot: Power down']
    else:
        release = '6.12.121-keruba'
        if cpus > 1:
            before.append('Keruba SMP online=4')
            after[:0] = ['Keruba SMP outstanding_at_stop=0', 'Keruba SMP parked=3 migrations=1']
    release_fields = CHECK['CHECK']['RELEASE']
    userspace = [f'Linux {release} x86_64', *release_fields, 'bash=5.3.9(1)-release', 'dash=42',
                 'bash\t5.3-2ubuntu1', 'dash\t0.5.12-12ubuntu3', 'libc6:amd64\t2.43-2ubuntu2.3',
                 release_fields[0], 'apt 3.2.0 (amd64)', 'UBUNTU-PIPELINE', 'mounts=proc:tmpfs',
                 'dpkg-arch=amd64']
    lines = [*before, 'ubuntu# /bin/bash', 'UBUNTU-BEGIN', *userspace, *PACKAGES['EXPECTED'][phase],
             'UBUNTU-END', 'UBUNTU-STATUS:0', 'ubuntu# exit', *after]
    return '\r\n'.join(lines).encode()


class UbuntuBaseAmd64(unittest.TestCase):
    def test_launch_is_the_native_q35_profile_with_no_network_forwarding(self):
        disk = Path('/tmp/root,base.img')
        argv = CHECK['command']('/qemu', Path('/kernel'), disk, 4)
        self.assertEqual(option(argv, '-machine'), 'pc-q35-9.2')
        self.assertEqual(option(argv, '-accel'), 'kvm')
        self.assertEqual(option(argv, '-cpu'), 'host,-x2apic')
        self.assertEqual(option(argv, '-m'), '512M')
        self.assertEqual(option(argv, '-smp'), '4')
        self.assertEqual(option(argv, '-netdev'), 'user,id=net0,restrict=on,ipv6=off')
        self.assertIn('console=ttyS0,115200 root=/dev/vda', option(argv, '-append'))
        self.assertIn('init=/sbin/init', option(argv, '-append'))
        self.assertNotIn('quiet', option(argv, '-append').split())
        self.assertNotIn('-initrd', argv)
        backing = json.loads(option(argv, '-blockdev'))
        self.assertEqual(backing['file']['filename'], str(disk))
        self.assertFalse(backing['read-only'])

    def test_native_serial_checks_identity_package_phase_and_shutdown(self):
        check = CHECK['check_serial']
        for cpus in (1, 4):
            for origin in ('keruba', 'linux'):
                for phase, system in PACKAGES['phases'](origin):
                    with self.subTest(cpus=cpus, origin=origin, phase=phase):
                        check(serial(system, cpus, phase), system, cpus, phase)
        raw = serial('keruba', 4, 'purge')
        mutations = ((b'dpkg-arch=amd64', b'dpkg-arch=arm64', 'package observations'),
                     (b'Linux 6.12.121-keruba x86_64', b'Linux 6.12.121 x86_64', 'package observations'),
                     (b'package=absent', b'package=present', 'package observations'),
                     (b'Keruba x86_64 / PVH', b'Keruba arm64', 'PVH boot'),
                     (b'parked=3', b'parked=2', 'SMP shutdown'),
                     (b'UBUNTU-STATUS:0', b'UBUNTU-STATUS:1', 'missing or duplicated observation'))
        for old, new, message in mutations:
            with self.subTest(old=old), self.assertRaisesRegex(ValueError, message):
                check(raw.replace(old, new), 'keruba', 4, 'purge')
        with self.assertRaisesRegex(ValueError, 'Linux boot CPU count'):
            check(serial('linux', 1, 'install'), 'linux', 4, 'install')

    def test_run_and_review_keep_each_disk_exchange_independent(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            qemu = root / 'qemu'
            qemu.write_bytes(b'test qemu')
            linux = root / 'linux'
            linux.write_bytes(b'test linux')
            keruba = root / 'keruba'
            keruba.write_bytes(b'test keruba')
            pristine = root / 'pristine.img'
            pristine.write_bytes(b'test pristine disk')
            sha = CHECK['sha']
            args = Namespace(out=root / 'result', review=False, cpus=None, kernel=keruba,
                             qemu=str(qemu), linux_image=linux, disk=pristine, timeout=10)

            def prepare_disk(profile, output, source):
                self.assertEqual(profile, 'base')
                output.write_bytes(source.read_bytes())

            def boot(argv, timeout, case, *, drive):
                phase = case.name.rsplit('-', 1)[-1]
                system = next(name for name, filename in CHECK['KERNELS'].items()
                              if Path(option(argv, '-kernel')).name == filename)
                self.assertEqual(drive, CHECK['drive'](phase))
                data = serial(system, int(option(argv, '-smp')), phase)
                (case / 'serial.bin').write_bytes(data)
                (case / 'qemu-stderr.bin').write_bytes(b'')
                with (case / 'root.img').open('ab') as disk:
                    disk.write(f'|{system}:{phase}'.encode())
                return data, b'', 0

            fsck = Mock(return_value='/image: clean files, blocks\n')
            with (patch.dict(GLOBALS, LINUX_SHA=sha(linux), BASE_SHA=sha(pristine),
                             qemu_version=lambda _: 'QEMU emulator version 9.2.1'),
                  patch.dict(CHECK['IMAGES'], prepare_disk=prepare_disk, check=fsck),
                  patch.dict(CHECK['SMOKE'], executable=lambda _: str(qemu), boot=boot),
                  contextlib.redirect_stdout(io.StringIO())):
                CHECK['run'](args)
                results = json.loads((args.out / 'result.json').read_text())
                self.assertEqual(results['schema'], CHECK['SCHEMA'])
                self.assertEqual(results['cpus'], [1, 4])
                self.assertEqual(results['kernel_sha256'], {'keruba': sha(keruba), 'linux': sha(linux)})
                self.assertEqual(len(results['boots']), 12)
                index = 0
                for cpus in (1, 4):
                    for origin in ('keruba', 'linux'):
                        previous = sha(pristine)
                        for phase, system in PACKAGES['phases'](origin):
                            record = results['boots'][index]
                            self.assertEqual((record['cpus'], record['origin'], record['phase'], record['system']),
                                             (cpus, origin, phase, system))
                            self.assertEqual(record['before'], previous)
                            previous = record['after']
                            self.assertEqual(previous, sha(args.out / record['case'] / 'root.img'))
                            index += 1
                self.assertEqual(fsck.call_count, 12)
                self.assertEqual(pristine.read_bytes(), b'test pristine disk')
                self.assertEqual((args.out / 'base.img').read_bytes(), pristine.read_bytes())

                with patch.dict(CHECK['SMOKE'], boot=Mock(side_effect=AssertionError('review launched QEMU'))):
                    args.review = True
                    CHECK['run'](args)
                    self.assertEqual(fsck.call_count, 24)
                    stdin = args.out / results['boots'][1]['case'] / 'stdin.bin'
                    saved = stdin.read_bytes()
                    stdin.write_bytes(b'changed serial input')
                    with self.assertRaisesRegex(ValueError, 'wrong serial input'):
                        CHECK['run'](args)
                    stdin.write_bytes(saved)
                    last = args.out / results['boots'][-1]['case'] / 'root.img'
                    last.write_bytes(b'changed final disk')
                    with self.assertRaisesRegex(ValueError, 'record changed on independent review'):
                        CHECK['run'](args)

    def test_prepare_rejects_a_different_reference_kernel_before_copying(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            image = root / 'unknown.bzImage'
            image.write_bytes(b'another kernel')
            args = Namespace(out=root / 'new', qemu='/qemu', linux_image=image)
            with (patch.dict(CHECK['SMOKE'], executable=lambda name: name),
                  self.assertRaisesRegex(ValueError, 'reference Linux bzImage')):
                CHECK['prepare'](args, args.out)
            self.assertFalse(args.out.exists())


if __name__ == '__main__':
    unittest.main()
