#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run Alpine's RAM and file checks on ordinary Arm virt and x86-64 q35 guests."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

import linux_x86 as x86
from rust_tools import llvm_tool
import xavier_alpine as alpine

ARM_TARGET = 'aarch64-unknown-none-softfloat'
X86_TARGET = 'x86_64-unknown-none'


def build(folder, target):
    subprocess.run(['cargo', 'build', '--offline', '--locked', '--target', target, '--release',
                    '--target-dir', folder, '-p', 'keruba-linux', '--features', 'dynamic-ram,paired',
                    '--bin', 'keruba-linux'], check=True, cwd=alpine.ROOT)
    elf = folder / 'keruba-linux.elf'
    shutil.copyfile(folder / target / 'release/keruba-linux', elf)
    if target == X86_TARGET:
        return elf
    objcopy, error = llvm_tool('llvm-objcopy')
    alpine.check(objcopy, error)
    image = folder / 'Image'
    subprocess.run([objcopy, '-O', 'binary', elf, image], check=True)
    return image


def run(folder, kernel, cpio, arch, args, *, linux):
    output = folder / ('linux' if linux else 'keruba')
    output.mkdir(exist_ok=True)
    (output / 'record.json').unlink(missing_ok=True)
    if arch == 'x86_64':
        qemu = alpine.SMOKE.executable(args.qemu or x86.DEFAULT_QEMU)
        cmd = x86.qemu_command(qemu, kernel, cpio, cpus=4, accel=args.accel)
        cmd[-1] = cmd[-1].replace(' quiet ', ' ')
    else:
        qemu = alpine.SMOKE.executable(args.qemu or 'qemu-system-aarch64')
        cmd = alpine.REF.qemu_command(qemu, kernel, cpio, cpus=4)
    cmd[cmd.index('-m')+1] = f'{args.ram_mib}M'
    if not linux:
        cmd[-1] += ' keruba.audit=memory keruba.cpus=4'
    cmd[-1] += ' ' + alpine.THREAD_ARGS
    commands = list(alpine.COMMANDS[:-1]) + alpine.capacity_commands(*args.capacity)
    commands.append(f'shared-check {args.shared}'.encode())
    if arch == 'x86_64':
        commands.append(b'map32')
    commands.append(alpine.COMMANDS[-1])
    drive = [(alpine.PROMPT, c + b'\n') for c in commands]
    raw, err, rc = alpine.SMOKE.boot(cmd, args.timeout, output, drive)
    alpine.check(not err and rc == 0, f'boot failed, see {output}')
    observed = alpine.observe(raw, linux=linux, guest=arch, ram_bytes=args.ram_mib << 20,
                              archive_bytes=cpio.stat().st_size, capacity=args.capacity,
                              shared=args.shared, map32=arch == 'x86_64')
    record = dict(command=list(map(str, cmd)), kernel=alpine.REF.digest(kernel),
                  archive=alpine.REF.digest(cpio), serial=sha256(raw).hexdigest(), observed=observed)
    (output / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print(f'{arch} {output.name} verified {args.capacity[0]} MiB twice, {args.capacity[1]} files, '
          f'{args.shared} MiB shared, six pthread cases and shutdown', flush=True)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    x86.options(cli)
    cli.add_argument('--qemu')
    cli.add_argument('--archive', type=Path, help='pinned Alpine minirootfs tarball')
    cli.add_argument('--packages', type=Path, help='cached APKs for this architecture')
    cli.add_argument('--headers', type=Path, default=alpine.BUILD['HEADERS'], help='pinned Arm musl development APK')
    cli.add_argument('--musl-include', type=Path, help='directory of x86-64 musl headers, including bits/')
    cli.add_argument('--clang', default='clang')
    cli.add_argument('--ram-mib', type=int, default=4096)
    cli.add_argument('--capacity', type=int, nargs=2, metavar=('MIB', 'FILES'), default=(256, 2048))
    cli.add_argument('--shared', type=int, default=32, metavar='MIB')
    cli.add_argument('--linux', type=Path, help='also boot the pinned Linux kernel on the same archive')
    cli.add_argument('--timeout', type=int, default=3600, help='seconds per guest')
    cli.add_argument('--out', type=Path)
    args = cli.parse_args()
    x86.defaults(cli, args)
    arch = 'x86_64' if args.x86_64 else 'aarch64'
    if args.x86_64 != bool(args.musl_include):
        cli.error('--musl-include is required for x86-64 only')
    if args.timeout < 1 or args.ram_mib < 2048 or max(args.capacity[0], args.shared) >= args.ram_mib:
        cli.error('choose a positive timeout and at least 2048 MiB with room for the workload')
    alpine.capacity_commands(*args.capacity)
    if not 3 <= args.shared <= 65535:
        cli.error('choose a shared size between 3 and 65535 MiB')
    if args.linux:
        alpine.REF.require_digest(args.linux, x86.LINUX_SHA if args.x86_64 else alpine.REF.LINUX_IMAGE_SHA)
    path = args.archive or alpine.BUILD['ARCHIVES'][arch][0]
    packages = args.packages or path.parent / 'packages'
    folder = (args.out or alpine.ROOT / 'target/linux/ram' / arch).resolve()
    folder.mkdir(parents=True, exist_ok=True)
    for name in ('keruba', 'linux'):
        (folder / name / 'record.json').unlink(missing_ok=True)
    cpio = folder / 'alpine.cpio'
    blob = alpine.archive(path, args.headers, packages, args.clang, arch=arch,
                          capacity=True, shared=True, include_dir=args.musl_include)
    with tempfile.TemporaryDirectory(dir=folder) as work:
        archive = Path(work) / cpio.name
        archive.write_bytes(blob)
        archive.replace(cpio)
    print(f'{arch} initrd {len(blob)} bytes {sha256(blob).hexdigest()}', flush=True)
    kernel = build(folder, X86_TARGET if args.x86_64 else ARM_TARGET)
    run(folder, kernel, cpio, arch, args, linux=False)
    if args.linux:
        run(folder, args.linux.resolve(), cpio, arch, args, linux=True)


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, RuntimeError, KeyError, tarfile.TarError, subprocess.SubprocessError,
            alpine.REF.RunError, alpine.SMOKE.SmokeError, alpine.BUILD['SMOKE']['SmokeError']) as error:
        sys.exit(f'RAM guest: {error}')
