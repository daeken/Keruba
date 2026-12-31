#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build a freestanding initramfs and check tmpfs MAP_SHARED in local AArch64 QEMU."""
import argparse
import json
from pathlib import Path
import runpy
import stat
import subprocess

HERE = Path(__file__).resolve().parent
disk_shutdown_error = runpy.run_path(str(HERE.parent / 'disk_shutdown.py'))['disk_shutdown_error']
CONSOLE = runpy.run_path(str(HERE / 'console.py'))
SMOKE = CONSOLE['SMOKE']
REF = SMOKE['reference']
STAGES = (
    b'seqnum-24', b'aliases-and-io', b'mprotect', b'private', b'fork',
    b'msync', b'unlink-close-unmap',
)


def build_initramfs(out):
    clang = SMOKE['executable']('clang')
    linker = SMOKE['linker_for'](SMOKE['executable']('rustc'))
    obj = out / 'probe.o'
    elf = out / 'probe.elf'
    archive = out / 'probe.cpio'
    subprocess.run([clang, *REF.COMPILE, '-c', str(HERE / 'shared_probe.c'), '-o', str(obj)], check=True)
    subprocess.run([linker, *REF.LINK, '-o', str(elf), str(obj)], check=True)
    REF.elf_inventory(elf)
    archive.write_bytes(SMOKE['archive_init'](
        elf.read_bytes(), extra=[REF.Entry('mnt', stat.S_IFDIR | 0o755)],
    ))
    return archive


def check_serial(lines, system, cpus):
    observed = [line for line in lines if line.startswith(b'TMPFS-SHARED-')]
    success = b'TMPFS-SHARED-PASS'
    expected = [b'TMPFS-SHARED-STAGE ' + stage for stage in STAGES] + [success]
    if observed != expected:
        failure = next((line for line in observed if line.startswith(b'TMPFS-SHARED-FAIL')), None)
        raise RuntimeError(failure.decode() if failure else f'incomplete probe output {observed!r}')
    boot = lines[:lines.index(expected[0])]
    shutdown = lines[lines.index(success) + 1:]
    if system == 'linux':
        count = f'smp: Brought up 1 node, {cpus} CPU' + ('s' if cpus > 1 else '')
        counts = [line for line in boot if b'smp: Brought up ' in line]
        if len(counts) != 1 or not counts[0].endswith(count.encode()):
            raise RuntimeError('Linux boot CPU count differs from the requested count')
        if not shutdown or not shutdown[-1].endswith(b'reboot: Power down'):
            raise RuntimeError('Linux did not power down after the probe')
    else:
        online = [line for line in boot if line.startswith(b'Keruba SMP online=')]
        if online != ([f'Keruba SMP online={cpus}'.encode()] if cpus > 1 else []):
            raise RuntimeError('Keruba boot CPU count differs from the requested count')
        if not shutdown or shutdown[-1] != b'Keruba power down':
            raise RuntimeError('Keruba did not power down after the probe')
        REF.check_keruba_shutdown(shutdown[:-1], cpus)


def run_guest(out, qemu, kernel, archive, empty, cpus, system):
    out.mkdir()
    command = CONSOLE['NETWORK']['qemu_command'](qemu, kernel, str(archive), None, None, cpus=cpus)
    # The large-root profile requires a VirtIO block device even with initramfs.
    # An unformatted, read-only placeholder ensures the test only uses tmpfs.
    command.extend(CONSOLE['DISK']['block_options'](empty, readonly=True))
    (out / 'argv.json').write_text(json.dumps(command, indent=2) + '\n')
    serial, stderr, status = SMOKE['boot'](command, 60, out)
    if status != 0 or stderr:
        raise RuntimeError(f'QEMU failed in {out} with status {status}')
    log = out / 'serial.bin'
    try:
        if error := disk_shutdown_error(serial):
            raise RuntimeError(error)
        check_serial(serial.replace(b'\r', b'').splitlines(), system, cpus)
    except (RuntimeError, REF.ObservationError) as exc:
        raise RuntimeError(f'{log}: {exc}') from exc
    print(f'PASS {system} with {cpus} CPU(s) ({log})', flush=True)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new directory for the initramfs and boot logs')
    cli.add_argument('--kernel', type=Path, help='prebuilt Keruba network large-root Image (default: build it)')
    cli.add_argument('--cpus', type=int, choices=(1, 4), help='CPU count (default: run both counts)')
    args = cli.parse_args(argv)
    try:
        out = args.out.expanduser().resolve()
        out.mkdir(mode=0o700, parents=True)
        qemu = CONSOLE['qemu_binary']('qemu-system-aarch64')
        kernels = {'linux': CONSOLE['linux_image'](), 'keruba': CONSOLE['keruba_image'](args.kernel)}
        archive = build_initramfs(out)
        empty = out / 'empty.img'
        with empty.open('wb') as handle:
            handle.truncate(16 * 1024 * 1024)
        for cpus in (1, 4) if args.cpus is None else (args.cpus,):
            for system, kernel in kernels.items():
                run_guest(out / f'{cpus}cpu-{system}', qemu, kernel, archive, empty, cpus, system)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError, SMOKE['SmokeError']) as exc:
        cli.exit(1, f'Tmpfs shared mapping check failed: {exc}\n')


if __name__ == '__main__':
    main()
