#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the opt-in Xavier kernel and BusyBox initrd. Never install or reboot."""
import argparse
from dataclasses import replace
from hashlib import sha256
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile

import linux_shell
from xavier import ROOT, TARGET, OUT, check
from rust_tools import llvm_tool

DEST = OUT / 'linux'
ELF = DEST / 'keruba-linux.elf'
IMAGE = DEST / 'Image'
INITRD = DEST / 'initrd.cpio'
ARGS = 'rdinit=/init keruba.audit=memory'
MACHINE = ('virt-10.0,virtualization=on,gic-version=2,secure=off,msi=off,'
           'acpi=off,dtb-randomness=off,virtio-mmio-transports=0')
LOAD = 0x80080000
FDT = 0x91000000
ARCHIVE = 0x93000000


def initrd(busybox):
    """Keep the pinned M4 init, interactive shell and applet set."""
    entries = linux_shell.archive_entries(busybox)
    extra = (b"echo\n"
             b"echo 'Keruba / BusyBox on AArch64'\n"
             b"/bin/uname -a\n"
             b"/bin/id\n"
             b"echo 'Type exit to return to the boot menu.'\n")
    return linux_shell.reference.pack_newc([
        replace(entry, data=entry.data + extra) if entry.name == 'etc/profile' else entry
        for entry in entries])


def header(image):
    check(len(image) >= 64, 'short Image')
    words = struct.unpack_from('<II6QII', image)
    check(words[:3] == (0x14000010, 0xd503201f, 0x80000), 'entry or load offset')
    check(len(image) <= words[3] <= 0x83e00000 - LOAD and words[3] % 4096 == 0,
          'bad kernel extent')
    check(words[4:] == (2, 0, 0, 0, 0x644d5241, 0), 'arm64 Image flags or magic')


def build(busybox):
    archive = initrd(busybox.read_bytes())
    check(0 < len(archive) <= 16 << 20, 'initrd extent')
    objcopy, error = llvm_tool('llvm-objcopy')
    check(objcopy, error)
    DEST.mkdir(parents=True, exist_ok=True)
    subprocess.run(['cargo', 'build', '--offline', '--locked', '--target', TARGET, '--release',
                    '--target-dir', DEST, '-p', 'keruba-linux', '--features', 'xavier',
                    '--bin', 'keruba-linux'], check=True, cwd=ROOT)
    with tempfile.TemporaryDirectory(dir=DEST) as work:
        temp = Path(work)
        shutil.copyfile(DEST / TARGET / 'release/keruba-linux', temp / ELF.name)
        subprocess.run([objcopy, '-O', 'binary', temp / ELF.name, temp / IMAGE.name], check=True)
        header((temp / IMAGE.name).read_bytes())
        (temp / INITRD.name).write_bytes(archive)
        for path in (ELF, IMAGE, INITRD):
            os.replace(temp / path.name, path)
            print(path.relative_to(ROOT), path.stat().st_size, sha256(path.read_bytes()).hexdigest())


def load(path, addr):
    return ['-device', f'loader,file={str(path).replace(",", ",,")},addr={addr:#x},force-raw=on']


def smoke(qemu):
    """Enter the same Image at the same PA, on a GICv2 virt with PL011."""
    base = [qemu, '-accel', 'tcg', '-cpu', 'cortex-a72', '-m', '2048M', '-smp', '1',
            '-nodefaults', '-display', 'none', '-monitor', 'none', '-nic', 'none',
            '-no-reboot', '-serial', 'stdio']
    tree = DEST / 'virt.dtb'
    subprocess.run(base + ['-machine', f'{MACHINE},dumpdtb={tree}'], check=True, timeout=15)
    for name, address in [('linux,initrd-start', ARCHIVE),
                          ('linux,initrd-end', ARCHIVE + INITRD.stat().st_size)]:
        subprocess.run(['fdtput', '-t', 'x', tree, '/chosen', name, '0', hex(address)], check=True)
    subprocess.run(['fdtput', '-t', 's', tree, '/chosen', 'bootargs', ARGS], check=True)
    # QEMU starts its -kernel at the bottom of virt RAM. Leave EL2 and
    # all system registers intact. MOVZ x0, FDT / MOVZ x1, LOAD / BR x1.
    jump = DEST / 'virt-entry.bin'
    jump.write_bytes(struct.pack('<III', 0xd2a00000 | ((FDT >> 16) << 5),
                                 0xd2a00001 | ((LOAD >> 16) << 5), 0xd61f0020))
    cmd = (base + ['-machine', MACHINE, '-kernel', jump] + load(IMAGE, LOAD) +
           load(tree, FDT) + load(INITRD, ARCHIVE))
    script = (b"echo xavier-serial-$((17+25))\n"
              b"i=0; while [ $i -lt 512 ]; do i=$((i+1)); done; echo loop-$i\n"
              b"exit\n")
    serial = DEST / 'virt.serial.log'
    try:
        result = subprocess.run(cmd, input=script, stdout=subprocess.PIPE, timeout=25)
    except subprocess.TimeoutExpired as error:
        serial.write_bytes(error.stdout or b'')
        raise ValueError(f'timeout, see {serial}') from error
    serial.write_bytes(result.stdout)
    data = result.stdout.replace(b'\r', b'')
    print(data.decode('ascii', errors='backslashreplace'), end='')
    check(result.returncode == 0, 'QEMU failure')
    pos = 0
    for marker in [b'Keruba / QEMU virt / Xavier layout\n', b'Keruba EL2 -> EL1 ',
                   b'PPI 30 acknowledged\n', b'Keruba arm64 / FDT 0x91000000\n',
                   b'Keruba initrd 0x93000000..', b'Keruba EL0 /init entry=',
                   b'Keruba / BusyBox on AArch64\n', b'Linux ', b'-keruba', b'uid=0',
                   b'keruba$ ', b'\nxavier-serial-42\n', b'\nloop-512\n', b'Keruba MMU drained=',
                   b' zero=4096\n', b'Keruba timer preemptions=', b'Keruba power down\n']:
        index = data.find(marker, pos)
        check(index >= 0, f'missing or out of order {marker!r}')
        pos = index + len(marker)
    check(re.search(rb'Keruba timer preemptions=[1-9][0-9]*\n', data), 'no EL0 interrupt')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--busybox', type=Path, default=linux_shell.DEFAULT_BUSYBOX)
    parser.add_argument('--smoke', action='store_true', help='rehearse at EL2 with QEMU and fdtput')
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    args = parser.parse_args()
    build(args.busybox)
    if args.smoke:
        smoke(args.qemu)


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError, linux_shell.LauncherError) as error:
        sys.exit(f'Xavier kernel failed: {error}')
