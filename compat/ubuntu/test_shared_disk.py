# SPDX-License-Identifier: MIT
"""Host-only regressions for the shared ext4 handoff evidence."""
from argparse import Namespace
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

CHECK = runpy.run_path(str(Path(__file__).with_name('shared_disk.py')))
STEPS = {
    'write': b'mounted-rw aliases-and-io private-and-fork grow-with-mapped-header sendfile-close-unlink sync create-513-links unmounted',
    'read': b'mounted-rw readback verify-513-links unmounted',
}
STARTUP = {
    False: b'Keruba arm64 / FDT 0x48200000\nKeruba EL0 /init entry=0x210000 sp=0x3feffea0\n',
    True: b'Keruba x86_64 / PVH 0x1580\nKeruba CPL3 /init entry=0x401000 sp=0x3feffea0\n',
}


def serial(system, cpus, phase, *, x86=False):
    body = b''.join(b'EXT4-SHARED-STAGE ' + step + b'\n' for step in STEPS[phase].split())
    body += f'EXT4-SHARED-{phase.upper()}-PASS\n'.encode()
    if system == 'linux':
        boot = b'[    0.000000] Linux version 6.12.121 (keruba@reference)\n'
        boot += f'[    0.156256] smp: Brought up 1 node, {cpus} CPU'.encode()
        boot += b's\n' if cpus == 4 else b'\n'
        return (boot + body + b'[    0.425786] reboot: Power down\n').replace(b'\n', b'\r\n')
    boot, shutdown = STARTUP[x86], b''
    if cpus == 4:
        boot += b'Keruba SMP online=4\n'
        shutdown = b'Keruba SMP outstanding_at_stop=0\n'
        shutdown += b''.join(f'Keruba SMP cpu={i} runs=1 timer=0\n'.encode() for i in range(4))
        shutdown += b'Keruba SMP parked=3 migrations=0 overlap_ns=0\n'
    return boot + body + shutdown + b'Keruba power down\n'


def elf_bytes(x86):
    elf = bytearray(64)
    elf[:7] = b'\x7fELF\x02\x01\x01'
    elf[16:20] = b'\x02\0' + (62 if x86 else 183).to_bytes(2, 'little')
    return bytes(elf)


class SharedDiskTests(unittest.TestCase):
    def test_probe_markers_and_kernel_shutdown(self):
        check_serial = CHECK['check_serial']
        for x86 in (False, True):
            for system in ('linux', 'keruba'):
                for phase in STEPS:
                    for cpus in (1, 4):
                        with self.subTest(x86=x86, system=system, phase=phase, cpus=cpus):
                            check_serial(serial(system, cpus, phase, x86=x86), system, cpus, phase, x86=x86)

        linux = serial('linux', 4, 'write', x86=True)
        keruba = serial('keruba', 4, 'write', x86=True)
        arm = serial('keruba', 4, 'write')
        for bad in (arm.replace(b'arm64', b'x86_64'), arm.replace(b'EL0', b'CPL3'), STARTUP[0] + arm):
            with self.assertRaisesRegex(RuntimeError, 'architecture boot'):
                check_serial(bad, 'keruba', 4, 'write')
        invalid = (
            (keruba[:-1], 'keruba', 'incomplete serial'),
            (keruba.replace(b'private', b'priva\rte'), 'keruba', 'embedded carriage'),
            (keruba.replace(b'create-513-links', b'verify-513-links'), 'keruba', 'incomplete probe'),
            (keruba + b'Keruba kernel trap\n', 'keruba', 'kernel failure'),
            (keruba + b'Keruba boot refused ext4 errno 110\n', 'keruba', 'kernel failure'),
            (linux.replace(b'private-and-fork', b'readback'), 'linux', 'incomplete probe'),
            (linux.replace(b'4 CPUs', b'1 CPU'), 'linux', 'CPU count'),
            (linux.replace(b'reboot: Power down', b'Kernel panic'), 'linux', 'kernel failure'),
            (linux + b'[    1.0] reboot: Power down\r\n', 'linux', 'power down'),
            (keruba.replace(b'Keruba CPL3', b'Keruba EL0'), 'keruba', 'architecture boot'),
            (keruba.replace(b'down\n', b'down\nextra\n'), 'keruba', 'power down'),
            (keruba.replace(b'parked=3', b'parked=2'), 'keruba', 'SMP shutdown mismatch'),
            (b'Keruba disk shutdown errno 5, shared writeback failed, offline check required\n' + keruba,
             'keruba', 'disk shutdown errno'),
        )
        for raw, system, message in invalid:
            with self.subTest(message=message), self.assertRaisesRegex(
                    (RuntimeError, CHECK['REF'].ObservationError), message):
                check_serial(raw, system, 4, 'write', x86=True)

    def test_prebuilt_archive_matches_architecture_and_devices(self):
        with tempfile.TemporaryDirectory() as temporary:
            archive = Path(temporary) / 'probe.cpio'
            data = CHECK['archive_bytes'](elf_bytes(True))
            archive.write_bytes(data)
            CHECK['check_initramfs'](archive, x86=True)
            with self.assertRaisesRegex(RuntimeError, 'wrong executable architecture'):
                CHECK['check_initramfs'](archive, x86=False)
            archive.write_bytes(data.replace(b'dev/vda\0', b'dev/vdb\0'))
            with self.assertRaisesRegex(RuntimeError, 'unexpected entries'):
                CHECK['check_initramfs'](archive, x86=True)

    def test_both_handoff_orders_and_review(self):
        for x86 in (False, True):
            for dynamic in (False, True):
                with self.subTest(x86=x86, dynamic=dynamic):
                    self.run_and_review(x86, dynamic)

    def run_and_review(self, x86, dynamic):
        run = CHECK['run']
        with tempfile.TemporaryDirectory() as temporary, redirect_stdout(StringIO()):
            folder = Path(temporary)
            out, retained = folder / 'new', folder / 'retained'
            inputs = {key: folder / key for key in ('disk', 'linux', 'keruba', 'archive', 'qemu')}
            for key in ('linux', 'keruba', 'qemu'):
                inputs[key].write_text(key)
            inputs['archive'].write_bytes(CHECK['archive_bytes'](elf_bytes(x86)))
            disk = bytearray(2048)
            disk[1024 + 0x5c] = 4  # s_feature_compat.has_journal
            inputs['disk'].write_bytes(disk)

            def boot(argv, _timeout, case):
                count, writer, _, reader, phase = case.name.split('-')
                cpus = int(count.removesuffix('cpu'))
                system = writer if phase == 'write' else reader
                raw = serial(system, cpus, phase, x86=x86)
                cpu_index = argv.index('-smp')
                self.assertEqual(argv[cpu_index + 1], str(cpus))
                self.assertIn('virtio-blk-pci,disable-legacy=on,drive=rootfs' if x86
                              else 'virtio-blk-device,drive=rootfs', argv)
                self.assertIn('kvm' if x86 else f'tcg,thread={"multi" if cpus == 4 else "single"}', argv)
                self.assertNotIn(' quiet ', argv[argv.index('-append') + 1])
                if x86:
                    self.assertIn('pc-q35-9.2', argv)
                if dynamic:
                    self.assertNotIn('-netdev', argv)
                    self.assertEqual(argv[argv.index('-m') + 1], '2048M')
                else:
                    self.assertIn('user,id=net0,restrict=on,ipv6=off', argv)
                image = case / 'data.img'
                data = bytearray(image.read_bytes())
                self.assertEqual(data[1], ord('L' if writer == 'linux' else 'K') if phase == 'read' else 0)
                if phase == 'write':
                    data[1] = ord('L' if writer == 'linux' else 'K')
                    image.write_bytes(data)
                (case / 'serial.bin').write_bytes(raw)
                (case / 'qemu-stderr.bin').write_bytes(b'')
                return raw, b'', 0

            def fsck(_image, *, native):
                copy = './image' if native else '/tmp/image'
                passes = ''.join(f'Pass {i}: clean\n' for i in range(1, 6))
                return f'e2fsck test\n{passes}{copy}: 1/2 files, 3/4 blocks\n'

            args = [str(out), '--qemu', str(inputs['qemu']), '--kernel', str(inputs['keruba']),
                    '--linux-image', str(inputs['linux']), '--disk', str(inputs['disk']),
                    '--initramfs', str(inputs['archive'])]
            if dynamic:
                args.append('--dynamic-disk')
            if x86:
                args += ['--x86_64', '--accel', 'kvm']
            unavailable = AssertionError('offline review must not launch QEMU')
            with (patch.dict(CHECK['SMOKE'], boot=boot, executable=lambda name: name),
                  patch.dict(CHECK['CONSOLE'], qemu_binary=lambda name: name),
                  patch.dict(CHECK['EXT4'], check=fsck),
                  patch.dict(run.__globals__, linux_pin=lambda _x86: CHECK['sha'](inputs['linux']))):
                CHECK['main'](args)
                self.assertEqual(inputs['disk'].read_bytes(), disk)
                record = json.loads((out / 'result.json').read_text())
                self.assertFalse(record['partial'])
                self.assertEqual([b['case'] for b in record['boots']], [
                    f'{cpus}cpu-{order}-{phase}' for cpus in (1, 4)
                    for order in ('keruba-to-linux', 'linux-to-keruba') for phase in ('write', 'read')
                ])

                out.rename(retained)
                inputs['qemu'].unlink()
                with patch.dict(CHECK['SMOKE'], boot=unavailable, executable=unavailable):
                    CHECK['main'](['--review', '--native-tools', str(retained)])
                    reader = retained / '1cpu-keruba-to-linux-read'
                    request = json.loads((reader / 'launch.json').read_text())
                    request['before_sha256'] = record['pristine_sha256']
                    (reader / 'launch.json').write_text(json.dumps(request))
                    with self.assertRaisesRegex(RuntimeError, 'wrong QEMU command or input disk'):
                        run(Namespace(out=retained, review=True, build_initramfs=False, native_tools=True, x86_64=x86))


if __name__ == '__main__':
    unittest.main()
