#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Exercise native AF_UNIX syscalls on Keruba and the Linux reference."""
import argparse
import json
from pathlib import Path
import runpy
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
CONSOLE = runpy.run_path(str(HERE / 'console.py'))
SMOKE = CONSOLE['SMOKE']
disk_shutdown_error = runpy.run_path(str(HERE.parent / 'disk_shutdown.py'))['disk_shutdown_error']


def build_probe(out):
    reference = SMOKE['reference']
    clang = SMOKE['executable']('clang')
    linker = SMOKE['linker_for'](SMOKE['executable']('rustc'))
    object_file = out / 'unix-probe.o'
    program = out / 'unix-probe'
    subprocess.run([clang, *reference.COMPILE, '-c', str(HERE / 'unix-probe.c'),
                    '-o', str(object_file)], check=True)
    subprocess.run([linker, *reference.LINK, '-o', str(program), str(object_file)], check=True)
    return program.read_bytes()


def serial_input(program):
    prompt = CONSOLE['PROMPT']
    yield prompt, b': > /run/unix-probe\n'
    # Keep each command below the serial line limit and wait for the next
    # prompt before sending another portion of the ELF file.
    for start in range(0, len(program), 192):
        escaped = ''.join(f'\\x{byte:02x}' for byte in program[start:start + 192]).encode()
        yield prompt, b"printf '%b' '" + escaped + b"' >> /run/unix-probe\n"
    yield prompt, (
        b'/opt/keruba/busybox chmod 755 /run/unix-probe && /run/unix-probe; '
        b'printf "UNIX-STATUS:%s\\n" "$?"\n'
    )
    yield b'\r\nUNIX-STATUS:', b'exit\n'


def boot(out, qemu, kernel, base, program, cpus):
    out.mkdir()
    disk = out / 'root.img'
    shutil.copyfile(base, disk)
    command = CONSOLE['command'](qemu, kernel, disk, cpus)
    (out / 'argv.json').write_text(json.dumps(command, indent=2) + '\n')
    serial, errors, status = SMOKE['boot'](command, 240, out, drive=list(serial_input(program)))
    if error := disk_shutdown_error(serial):
        raise RuntimeError(f'{out / "serial.bin"}: {error}')
    lines = serial.replace(b'\r', b'').splitlines()
    shutdown = b'Keruba power down' if out.name == 'keruba' else b'reboot: Power down'
    if (status != 0 or errors or lines.count(b'UNIX-GUEST-PASS') != 1
            or lines.count(b'UNIX-STATUS:0') != 1 or not lines[-1].endswith(shutdown)):
        raise RuntimeError(f'{out / "serial.bin"} did not report a clean AF_UNIX run')
    report = CONSOLE['BASE']['EXT4']['check'](disk)
    (out / 'e2fsck.txt').write_text(report)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new directory for commands, disks and guest logs')
    cli.add_argument('--disk', type=Path, help='pristine Ubuntu Base disk (default: build offline)')
    cli.add_argument('--kernel', type=Path, help='prebuilt network-enabled Keruba Image with large-root')
    cli.add_argument('--cpus', type=int, choices=(1, 4), default=1)
    args = cli.parse_args()
    try:
        qemu = CONSOLE['qemu_binary']('qemu-system-aarch64')
        linux = CONSOLE['linux_image']()
        keruba = CONSOLE['keruba_image'](args.kernel)
        out = args.out.expanduser().resolve()
        out.mkdir(mode=0o700, parents=True)
        program = build_probe(out)
        base = out / 'base.img'
        CONSOLE['prepare_disk'](base, args.disk)
        for name, kernel in (('linux', linux), ('keruba', keruba)):
            print(f'Checking AF_UNIX on {name}', flush=True)
            boot(out / name, qemu, kernel, base, program, args.cpus)
        print(f'PASS Linux and Keruba AF_UNIX ({out})')
    except (SMOKE['SmokeError'], OSError, RuntimeError, ValueError, subprocess.SubprocessError) as exc:
        cli.exit(1, f'AF_UNIX check failed: {exc}\n')


if __name__ == '__main__':
    main()
