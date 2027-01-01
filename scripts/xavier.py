#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build Keruba's standalone Tegra194 Image. Never install or reboot a board."""
import argparse
from hashlib import sha256
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from rust_tools import llvm_tool, rustc_program

ROOT = Path(__file__).resolve().parents[1]
TARGET = 'aarch64-unknown-none-softfloat'
OUT = ROOT / 'target/xavier'
MACHINE = 'virt-10.0,virtualization=on,gic-version=3'


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def header(image):
    check(len(image) >= 64, 'short arm64 Image')
    fields = struct.unpack_from('<II6QII', image)
    check(fields[:3] == (0x14000010, 0xd503201f, 0x80000), 'entry or load offset')
    check(fields[3] == len(image) + 65536 and len(image) % 4096 == 0, 'stack extent')
    check(fields[4:] == (2, 0, 0, 0, 0x644d5241, 0), 'arm64 Image flags or magic')


def build(*, storage=False):
    objcopy, error = llvm_tool('llvm-objcopy')
    check(objcopy, error)
    rustc, _ = rustc_program()
    out = OUT / "storage" if storage else OUT
    out.mkdir(parents=True, exist_ok=True)
    command = [rustc, '--edition', '2024', '--target', TARGET, '-C', 'panic=abort',
               '-C', 'codegen-units=1', '-C', 'opt-level=s', '-C', 'relocation-model=static',
               '-C', 'link-arg=--build-id=none', '-C', 'link-arg=-zmax-page-size=4096',
               '-C', 'link-arg=-Tkernel/xavier/linker.ld', '-Dwarnings', 'kernel/xavier/main.rs']
    if storage:
        command += ['--cfg', 'storage']
    with tempfile.TemporaryDirectory(dir=out) as work:
        folder = Path(work)
        for name, base in [('xavier', '0x80000000'), ('virt', '0x40000000')]:
            elf = folder / (name + '.elf')
            subprocess.run(command + ['-C', f'link-arg=--defsym=ram_base={base}', '-o', elf],
                           cwd=ROOT, check=True)
            subprocess.run([objcopy, '-O', 'binary', elf, folder / name], check=True)
        image = (folder / 'xavier').read_bytes()
        header(image)
        check(image == (folder / 'virt').read_bytes(), 'image contains load-address-dependent bytes')
        os.replace(folder / 'xavier.elf', out / 'xavier.elf')
        os.replace(folder / 'xavier', out / 'Image')
    print('Image', len(image), 'bytes', sha256(image).hexdigest())
    return out / 'Image'


def smoke(qemu, path, *, storage=False):
    cmd = [qemu, '-accel', 'tcg', '-machine', MACHINE, '-cpu', 'cortex-a72', '-m', '512M',
           '-smp', '1', '-nodefaults', '-display', 'none', '-monitor', 'none', '-nic', 'none',
           '-serial', 'stdio', '-no-reboot', '-kernel', path]
    proc = subprocess.run(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, timeout=15, check=True)
    data = proc.stdout
    (path.parent / 'virt.serial.log').write_bytes(data)
    print(data.decode('ascii'), end='')
    check(data.startswith(b'\r\nKeruba / AArch64\r\nQEMU virt / PL011\r\nEL2  MIDR '),
          'missing virtual boot marker')
    result = b'\r\nKeruba serial OK\r\n'
    if storage:
        result += b'Keruba storage inventory\r\nStorage skipped on virt\r\n'
    check(b'\r\nImage 0x0000000040080000  FDT bytes ' in data and
          data.endswith(result + b'PSCI SYSTEM_RESET\r\n'), 'incomplete boot')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--smoke', action='store_true', help='run the same file on virt at EL2')
    parser.add_argument('--storage', action='store_true', help='include the Tegra194 storage inventory')
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    args = parser.parse_args()
    path = build(storage=args.storage)
    if args.smoke:
        smoke(args.qemu, path, storage=args.storage)


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'Xavier probe failed: {error}')
