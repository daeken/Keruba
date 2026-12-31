#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot an isolated guest and verify the inotify syscall ABI."""

import argparse
import hashlib
from pathlib import Path
import re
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
    cli.add_argument('--linux', type=Path, help='also compare portable watches against pinned Linux')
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
    reference = disk_runner['REF']
    if a.linux is not None:
        expected = (runpy.run_path(str(ROOT / 'compat/x86_64/ubuntu/base_check.py'))['LINUX_SHA']
                    if x86 else reference.LINUX_IMAGE_SHA)
        if hashlib.sha256(a.linux.read_bytes()).hexdigest() != expected:
            cli.error('wrong Linux reference image')

    disk = out / 'scratch.img'
    with disk.open('xb') as image:
        image.truncate(8 << 20)

    def check(image, archive, log, *, linux=False):
        command = disk_runner['qemu_command'](qemu, image, archive, disk,
                                             x86=x86, accel='tcg', readonly=True)
        if not x86:
            command += [
                '-netdev', 'hubport,id=net0,hubid=0',
                '-device', 'virtio-net-device,netdev=net0',
                '-object', 'rng-random,filename=/dev/urandom,id=rng0',
                '-device', 'virtio-rng-device,rng=rng0',
            ]
        with log.open('xb') as stream, log.with_suffix('.stderr').open('xb') as err:
            result = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=stream,
                                    stderr=err, timeout=45)
        serial = log.read_bytes()
        try:
            validate(serial, result.returncode, linux=linux, stderr=log.with_suffix('.stderr').read_bytes())
        except ValueError as exc:
            cli.exit(1, f'{exc}. See {log} and {log.with_suffix(".stderr")}\n')
        print(f'{arch} inotify probe passed. Transcript in {log}')

    archive = build(out, reference, clang, linker, arch, x86, common=False)
    check(kernel, archive, out / 'serial.bin')
    if a.linux is not None:
        # Keep the Arm cgroup.events regression above. Linux can defer
        # the final watch removal for that virtual file after rmdir.
        if not x86:
            common = out / 'common'
            common.mkdir()
            archive = build(common, reference, clang, linker, arch, x86, common=True)
            check(kernel, archive, common / 'serial.bin')
        check(a.linux, archive, out / 'linux.bin', linux=True)


def validate(serial, status, *, linux, stderr=b''):
    lines = serial.splitlines()
    clean = lines and (bool(re.fullmatch(rb'(?:\[ *[0-9]+\.[0-9]+\] )?reboot: Power down', lines[-1]))
                       if linux else lines[-1] == b'Keruba power down')
    if (status != 0 or lines.count(b'KERUBA-INOTIFY-PASS') != 1
            or b'inotify probe failed' in serial or disk_shutdown_error(serial)
            or any(error in serial for error in (b'Keruba panic', b'Kernel panic -', b'BUG: '))
            or not clean or (stderr and not re.fullmatch(
                rb'(?:[^\n]*/)?qemu-system-aarch64: warning: hub 0 is not connected to host network\n', stderr))):
        raise ValueError('inotify probe or shutdown failed')


def build(out, reference, clang, linker, arch, x86, *, common):
    obj = out / 'inotify_probe.o'
    guest = out / 'inotify_probe.elf'
    subprocess.run([clang, f'--target={arch}-none-elf', '-std=gnu17', '-Oz', '-ffreestanding',
                    *(['-DCOMMON_WATCHES'] if common else []), '-fno-builtin', '-fno-stack-protector', '-c', SOURCE, '-o', obj], check=True)
    subprocess.run([linker, '-flavor', 'gnu', '-m', 'elf_x86_64' if x86 else 'aarch64elf',
                    '-nostdlib', '-static', '-e', '_start', '-z', 'max-page-size=4096',
                    '-Ttext=0x400000', '-o', guest, obj], check=True)
    archive = out / 'probe.cpio'
    archive.write_bytes(reference.pack_newc([
        reference.Entry('dev', stat.S_IFDIR | 0o755),
        reference.Entry('dev/console', stat.S_IFCHR | 0o600, major=5, minor=1),
        reference.Entry('init', stat.S_IFREG | 0o755, guest.read_bytes())]))
    return archive


if __name__ == '__main__':
    main()
