#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot an isolated guest and verify the inotify syscall ABI."""

import argparse
from pathlib import Path
import runpy
import shutil
import stat
import subprocess


ROOT = Path(__file__).resolve().parents[2]
SOURCE = Path(__file__).with_suffix('.c')
disk_shutdown_error = runpy.run_path(str(ROOT / 'compat/disk_shutdown.py'))['disk_shutdown_error']


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--kernel', required=True, type=Path,
                     help='AArch64 large-root Image or x86-64 disk PVH ELF')
    cli.add_argument('--out', required=True, type=Path, help='new evidence directory')
    cli.add_argument('--x86-64', action='store_true', help='test the x86-64 inotify ABI')
    cli.add_argument('--clang', default='clang')
    cli.add_argument('--qemu', help='override the architecture-specific QEMU executable')
    a = cli.parse_args()
    out = a.out.resolve()
    out.mkdir(parents=True)
    kernel = a.kernel.resolve(strict=True)
    x86 = a.x86_64
    arch = 'x86_64' if x86 else 'aarch64'
    smoke = runpy.run_path(str(ROOT / 'scripts/linux_smoke.py'))
    disk_runner = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
    clang = smoke['executable'](a.clang)
    linker = smoke['linker_for'](smoke['executable']('rustc'))
    qemu = shutil.which(a.qemu or f'qemu-system-{arch}')
    if not qemu:
        cli.error(f'QEMU is unavailable for {arch}')
    obj = out / 'inotify_probe.o'
    guest = out / 'inotify_probe.elf'
    subprocess.run([clang, f'--target={arch}-none-elf', '-std=gnu17', '-Oz', '-ffreestanding',
                    '-fno-builtin', '-fno-stack-protector', '-c', SOURCE, '-o', obj], check=True)
    subprocess.run([linker, '-flavor', 'gnu', '-m', 'elf_x86_64' if x86 else 'aarch64elf',
                    '-nostdlib', '-static', '-e', '_start', '-z', 'max-page-size=4096',
                    '-Ttext=0x400000', '-o', guest, obj], check=True)
    archive = out / 'probe.cpio'
    reference = disk_runner['REF']
    archive.write_bytes(reference.pack_newc([reference.Entry('init', stat.S_IFREG | 0o755,
                                                             guest.read_bytes())]))
    disk = out / 'scratch.img'
    with disk.open('xb') as image:
        image.truncate(8 << 20)
    command = disk_runner['qemu_command'](qemu, kernel, archive, disk,
                                         x86=x86, accel='tcg', readonly=True)
    if not x86:
        command += [
            '-netdev', 'hubport,id=net0,hubid=0',
            '-device', 'virtio-net-device,netdev=net0',
            '-object', 'rng-random,filename=/dev/urandom,id=rng0',
            '-device', 'virtio-rng-device,rng=rng0',
        ]
    log = out / 'serial.bin'
    with log.open('xb') as stream:
        result = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=stream,
                                stderr=subprocess.STDOUT, timeout=45)
    serial = log.read_bytes()
    if result.returncode != 0 or b'KERUBA-INOTIFY-PASS' not in serial.splitlines() or disk_shutdown_error(serial):
        cli.exit(1, serial.decode(errors='replace') + f'\nProbe failed. Transcript in {log}\n')
    print(f'{arch} inotify probe passed. Transcript in {log}')


if __name__ == '__main__':
    main()
