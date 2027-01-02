#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the opt-in Xavier kernel and BusyBox initrd. Never install or reboot."""
import argparse
from dataclasses import replace
from hashlib import sha256
import io
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile

import linux_shell
import linux_smp
from xavier import ROOT, TARGET, OUT, check
from rust_tools import llvm_tool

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


def check_platform(raw, cpus, *, physical, dynamic=False):
    """Check the board, CPU identities and timer before comparing the workload."""
    check(cpus in (2, 4, 8), 'expected 2, 4 or 8 CPUs')
    if physical:
        name = b'Keruba / Jetson AGX Xavier / Tegra194'
        part = rb'0x4e[0-9a-f]{2}004[0-9a-f]  counter 31250000 Hz'
        affinities = [0, 1, 0x100, 0x101, 0x200, 0x201, 0x300, 0x301]
    else:
        name = b'Keruba / QEMU virt / Xavier layout'
        part = rb'0x410fd08[0-9a-f]  counter 62500000 Hz'
        affinities = range(8)
    lines = raw.split(b'\r\n')
    check(len(lines) > 12 + cpus and lines[0] == lines[-1] == b'', 'truncated serial output')
    check(lines[1] == name and re.fullmatch(rb'Keruba EL2 -> EL1  MIDR ' + part, lines[2]),
          'wrong CPU or counter')
    mmu = b'Keruba MMU on / 40-bit PA / boot CPU' if dynamic else b'Keruba MMU on / 512 MiB / boot CPU'
    check(lines[3:6] == [mmu,
                         b'Keruba GICv2 / physical timer PPI 30 acknowledged',
                         b'Keruba arm64 / FDT 0x91000000'], 'early device or memory checks')
    expected = [f'Keruba CPU {i} affinity={affinities[i]:#x} timer=30'.encode()
                for i in range(cpus)]
    first = 10 if dynamic else 9
    check(lines[first:first + cpus] == expected, 'CPU affinity or timer acknowledgement')
    return lines


def check_smp(raw, cpus, *, physical):
    """Validate board identity and the SMP contract without changing the recording."""
    lines = check_platform(raw, cpus, physical=physical)
    # The reference checker expects LF from the kernel and CRLF from
    # userspace. The board console supplies CRLF for both. Retain all
    # userspace lines, including any unexpected or failing test output.
    common = b''.join(line + (b'\n' if line.startswith(b'Keruba ') else b'\r\n')
                      for line in lines[5:9] + lines[9 + cpus:-1])
    try:
        return linux_smp.check_result(common, b'', 0, cpus, False)
    except linux_smp.smoke.SmokeError as error:
        raise ValueError(str(error)) from error


def smp_archives(busybox, folder):
    """Package one compilation for both the initramfs and an existing Alpine shell."""
    with tempfile.TemporaryDirectory(dir=folder) as path:
        temp = Path(path)
        (temp / 'busybox').write_bytes(busybox)
        tools = linux_smp.smoke
        linux_smp.build_probes(temp, tools.executable('clang'),
                               tools.linker_for(tools.executable('rustc')))
        # Never pick up loose *.elf files left by an earlier build. The
        # programs in the tar must be the ones just added to the initramfs.
        data = io.BytesIO()
        with tarfile.open(fileobj=data, mode='w', format=tarfile.USTAR_FORMAT) as tar:
            for name in linux_smp.PROBES:
                program = temp / (name + '.elf')
                info = tarfile.TarInfo(name)
                info.mode = 0o755
                info.size = program.stat().st_size
                with program.open('rb') as source:
                    tar.addfile(info, source)
        return {'smp.cpio': linux_smp.archive(temp), 'smp.tar': data.getvalue()}


def build(busybox, cpus):
    folder = OUT / ('linux' if cpus == 1 else 'smp')
    folder.mkdir(parents=True, exist_ok=True)
    binary = busybox.read_bytes()
    archive = initrd(binary)
    features = 'xavier,paired' if cpus > 1 else 'xavier'
    files = {'initrd.cpio': archive}
    if cpus > 1:
        files.update(smp_archives(binary, folder))
    return build_images(folder, features, files)


def build_images(folder, features, archives):
    for name, data in archives.items():
        check(0 < len(data) <= 16 << 20, f'{name} extent')
    folder.mkdir(parents=True, exist_ok=True)
    objcopy, error = llvm_tool('llvm-objcopy')
    check(objcopy, error)
    package = ['-p', 'keruba-linux']
    if 'xavier-ethernet' in features.split(','):
        # Keep the builder's home out of panic locations in the boot Image.
        home = Path(os.environ.get('CARGO_HOME') or Path.home() / '.cargo').absolute()
        flags = [f'--remap-path-prefix={p}=/cargo' for p in dict.fromkeys((home, home.resolve()))]
        package = ['--manifest-path', ROOT / 'kernel/xavier-net/Cargo.toml',
                   '--config', f'target.{TARGET}.rustflags={json.dumps(flags)}']
    subprocess.run(['cargo', 'build', '--offline', '--locked', '--target', TARGET, '--release',
                    '--target-dir', folder, *package, '--features', features,
                    '--bin', 'keruba-linux'], check=True, cwd=ROOT)
    with tempfile.TemporaryDirectory(dir=folder) as work:
        temp = Path(work)
        names = ['keruba-linux.elf', 'Image', *archives]
        shutil.copyfile(folder / TARGET / 'release/keruba-linux', temp / names[0])
        subprocess.run([objcopy, '-O', 'binary', temp / names[0], temp / 'Image'], check=True)
        header((temp / 'Image').read_bytes())
        for name, data in archives.items():
            (temp / name).write_bytes(data)
        for name in names:
            path = folder / name
            os.replace(temp / name, path)
            print(path.relative_to(ROOT), path.stat().st_size, sha256(path.read_bytes()).hexdigest())
    return folder


def load(path, addr):
    return ['-device', f'loader,file={str(path).replace(",", ",,")},addr={addr:#x},force-raw=on']


def rehearsal(qemu, folder, cpus, archive, stem, args, *, memory_mib=2048, ethernet=False, disk=None):
    """Prepare the device tree and return the EL2 rehearsal command."""
    check((archive is None) != (disk is None), 'select one root source')
    check(2048 <= memory_mib <= 32768, 'QEMU Xavier RAM size')
    base = [qemu, '-accel', 'tcg', '-cpu', 'cortex-a72', '-m', f'{memory_mib}M', '-smp', str(cpus),
            '-nodefaults', '-display', 'none', '-monitor', 'none', '-nic', 'none',
            '-no-reboot', '-serial', 'stdio']
    machine = MACHINE
    if ethernet or disk is not None:
        machine = MACHINE.replace('virtio-mmio-transports=0', 'virtio-mmio-transports=32')
        base.extend(['-global', 'virtio-mmio.force-legacy=false'])
    if ethernet:
        # Rehearse on an isolated virtual network. Neither Tegra hardware nor
        # the development LAN is required to test the dual-platform image.
        base.extend(['-netdev', 'user,id=net0,restrict=on',
                     '-device', 'virtio-net-device,netdev=net0,mac=52:54:00:12:34:56',
                     '-object', 'rng-random,id=rng0,filename=/dev/urandom',
                     '-device', 'virtio-rng-device,rng=rng0'])
    tree = folder / (stem + '.dtb')
    subprocess.run(base + ['-machine', f'{machine},dumpdtb={tree}'], check=True, timeout=15)
    if archive is not None:
        for name, address in [('linux,initrd-start', ARCHIVE),
                              ('linux,initrd-end', ARCHIVE + archive.stat().st_size)]:
            subprocess.run(['fdtput', '-t', 'x', tree, '/chosen', name, '0', hex(address)], check=True)
        storage = load(archive, ARCHIVE)
    else:
        backend = {'driver': 'raw', 'node-name': 'rootfs',
                   'file': {'driver': 'file', 'filename': str(disk.resolve())}}
        storage = ['-blockdev', json.dumps(backend), '-device', 'virtio-blk-device,drive=rootfs']
    subprocess.run(['fdtput', '-t', 's', tree, '/chosen', 'bootargs', args], check=True)
    # QEMU starts its -kernel at the bottom of virt RAM. Leave EL2 and
    # all system registers intact. MOVZ x0, FDT / MOVZ x1, LOAD / BR x1.
    jump = folder / (stem + '-entry.bin')
    jump.write_bytes(struct.pack('<III', 0xd2a00000 | ((FDT >> 16) << 5),
                                 0xd2a00001 | ((LOAD >> 16) << 5), 0xd61f0020))
    return (base + ['-machine', machine, '-kernel', jump] + load(folder / 'Image', LOAD) +
            load(tree, FDT) + storage)


def smoke(qemu, folder, cpus, *, probes=False):
    """Enter the same Image at the same PA, on a GICv2 virt with PL011."""
    archive = folder / ('smp.cpio' if probes else 'initrd.cpio')
    stem = 'virt' if cpus == 1 else f'virt-{cpus}-' + ('probes' if probes else 'shell')
    args = ARGS if cpus == 1 else f'{ARGS} keruba.cpus={cpus}'
    cmd = rehearsal(qemu, folder, cpus, archive, stem, args)
    script = (b"echo xavier-serial-$((17+25))\n"
              b"i=0; while [ $i -lt 512 ]; do i=$((i+1)); done; echo loop-$i\n"
              b"exit\n")
    serial = folder / (stem + '.serial.log')
    try:
        result = subprocess.run(cmd, input=b'' if probes else script,
                                stdout=subprocess.PIPE, timeout=90 if probes else 25)
    except subprocess.TimeoutExpired as error:
        serial.write_bytes(error.stdout or b'')
        raise ValueError(f'timeout, see {serial}') from error
    serial.write_bytes(result.stdout)
    data = result.stdout.replace(b'\r', b'')
    print(data.decode('ascii', errors='backslashreplace'), end='')
    check(result.returncode == 0, 'QEMU failure')
    if probes:
        check_smp(result.stdout, cpus, physical=False)
        return
    pos = 0
    for marker in [b'Keruba / QEMU virt / Xavier layout\n', b'Keruba EL2 -> EL1 ',
                   b'PPI 30 acknowledged\n', b'Keruba arm64 / FDT 0x91000000\n',
                   b'Keruba initrd 0x93000000..', b'Keruba EL0 /init entry=',
                   b'Keruba / BusyBox on AArch64\n', b'Linux ', b'-keruba', b'uid=0',
                   b'keruba$ ', b'\nxavier-serial-42\n', b'\nloop-512\n', b'Keruba MMU drained=',
                   b' zero=4096\n', b'Keruba power down\n']:
        index = data.find(marker, pos)
        check(index >= 0, f'missing or out of order {marker!r}')
        pos = index + len(marker)
    if cpus == 1:
        check(re.search(rb'Keruba timer preemptions=[1-9][0-9]*\n', data), 'no EL0 interrupt')
    else:
        check(f'Keruba SMP online={cpus}\n'.encode() in data
              and f'Keruba SMP parked={cpus - 1} '.encode() in data, 'SMP startup or park')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--busybox', type=Path, default=linux_shell.DEFAULT_BUSYBOX)
    parser.add_argument('--smoke', action='store_true', help='rehearse at EL2 with QEMU and fdtput')
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--cpus', type=int, choices=(1, 2, 4, 8), default=1,
                        help='also build the paired kernel and SMP workload for 2, 4 or 8 CPUs')
    args = parser.parse_args()
    folder = build(args.busybox, args.cpus)
    if args.smoke:
        smoke(args.qemu, folder, args.cpus)
        if args.cpus > 1:
            smoke(args.qemu, folder, args.cpus, probes=True)


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError, linux_shell.LauncherError,
            linux_smp.smoke.SmokeError) as error:
        sys.exit(f'Xavier kernel failed: {error}')
