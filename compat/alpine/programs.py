#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Collect and review the linked Alpine and freestanding AArch64 mapping tests."""
import argparse
import json
from pathlib import Path
import runpy
import shutil
import struct
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
CHECK = runpy.run_path(str(HERE / 'check.py'))
PROBE = runpy.run_path(str(HERE / 'probe/run.py'))
REF = CHECK['REF']
SMOKE = CHECK['SMOKE']
sha, require = CHECK['sha'], CHECK['require']
COUNTS = (1, 4)
PROGRAMS = {'probe': 'probe.img', 'mapper': 'initramfs.cpio'}


def collect(out):
    out.mkdir(parents=True, mode=0o700)
    qemu = SMOKE['executable']('qemu-system-aarch64')
    version = subprocess.check_output([qemu, '--version'], text=True).splitlines()[0]
    require(version.split()[:4] == ['QEMU', 'emulator', 'version', REF.QEMU_VERSION], version)
    CHECK['write_json'](out / 'qemu.json', {'version': REF.QEMU_VERSION, 'sha256': sha(Path(qemu))})
    shutil.copyfile(CHECK['LINUX'], out / 'linux.Image')
    CHECK['verify_file'](out / 'linux.Image', REF.LINUX_IMAGE_SHA)
    for name in PROGRAMS:
        build = ['bash', 'scripts/linux_build.sh']
        if name == 'probe':
            build.append('--disk')
        image = subprocess.check_output(build, text=True, cwd=ROOT).splitlines()[-1]
        kernel = out / f'{name}.Image'
        shutil.copyfile(image, kernel)
        for cpus in COUNTS:
            args = [sys.executable, '-B', str(HERE / name / 'run.py'), str(out / f'{name}-{cpus}'),
                    '--kernel', str(kernel), '--linux-image', str(out / 'linux.Image'), '--cpus', str(cpus)]
            if name == 'probe':
                args += ['--timeout', '180']
            subprocess.run(args, cwd=ROOT, check=True)


def verify_guest(path, name, system, cpus):
    out = path.parents[1]
    kernel = out / (name + '.Image' if system == 'keruba' else 'linux.Image')
    qemu = SMOKE['executable']('qemu-system-aarch64')
    boot = path.parent / PROGRAMS[name]
    if name == 'probe':
        expected = CHECK['DISK']['fixture_command'](qemu, kernel, None, boot, cpus=cpus,
                                                     root=True, readonly=True)
    else:
        expected = REF.qemu_command(qemu, kernel, boot, cpus=cpus)
    process = json.loads((path / 'process.json').read_text())
    require(process['argv'] == expected, f'{path}: command mismatch')
    status = process['status']
    require(type(status) is int and status == 0, f'{path}: QEMU status {status}')
    serial = (path / 'serial.bin').read_bytes()
    require(not (path / 'qemu-stderr.bin').read_bytes(), f'{path}: unexpected emulator diagnostic')
    error = CHECK['disk_shutdown_error'](serial)
    require(error is None, f'{path}: {error}')
    if system == 'linux':
        require(f'Linux version {REF.LINUX_VERSION} '.encode() in serial, 'Linux banner mismatch')
        count = f'smp: Brought up 1 node, {cpus} CPU' + ('s' if cpus != 1 else '')
        require(any(line.endswith(count.encode()) for line in serial.splitlines()), 'Linux CPU count')
    else:
        require(serial.startswith(b'Keruba arm64 / FDT ') and serial.endswith(b'Keruba power down\n'),
                'expected Keruba boot and shutdown')
        require((b'Keruba SMP online=' in serial) == (cpus > 1), 'Keruba SMP mode')
        if cpus > 1:
            require(f'Keruba SMP online={cpus}'.encode() in serial.splitlines() and
                    b'Keruba SMP outstanding_at_stop=0' in serial and
                    f'Keruba SMP parked={cpus-1} '.encode() in serial, 'Keruba worker count')
    if name == 'probe':
        require(PROBE['check_output'](serial), f'{path}: dynamic probe output mismatch')
        if system == 'linux':
            require(b'rootfstype=ext4 ro init=/sbin/init' in serial and
                    b'reboot: Power down' in serial, 'Linux probe root or shutdown')
        else:
            require(b'Keruba root /dev/vda ext4 read_only=true' in serial, 'Keruba probe root')
    elif system == 'linux':
        marker = b'file-mmap-ok\r\n'
        exit_line = b'Attempted to kill init! exitcode=0x00000000'
        require(serial.splitlines(keepends=True).count(marker) == 1 and
                serial.count(b'Attempted to kill init!') == 1 and
                any(line.endswith(exit_line) for line in serial.partition(marker)[2].splitlines()),
                'Linux PID 1 observation')
    else:
        entry = struct.unpack_from('<Q', (path.parent / 'mapper.elf').read_bytes(), 24)[0]
        SMOKE['check_success'](serial, status, entry, b'file-mmap-ok\r\n', 0, cpus=cpus)
    return sha(path / 'serial.bin')


def review(out):
    linux = CHECK['verify_file'](out / 'linux.Image', REF.LINUX_IMAGE_SHA)
    qemu = json.loads((out / 'qemu.json').read_text())
    require(qemu['version'] == REF.QEMU_VERSION, 'QEMU version mismatch')
    CHECK['verify_file'](Path(SMOKE['executable']('qemu-system-aarch64')), qemu['sha256'])
    report = {'schema': 'keruba-alpine-programs/1', 'linux_sha256': linux, 'qemu': qemu}
    for name, boot in PROGRAMS.items():
        first = out / f'{name}-1'
        report[name] = {'kernel_sha256': sha(out / f'{name}.Image'), 'input_sha256': sha(first / boot)}
        row = report[name]
        if name == 'probe':
            row['output'] = [line.decode() for line in PROBE['EXPECTED']]
            row['programs'] = {p: sha(first / 'build' / p) for p in
                               ('keruba-probe', 'libkeruba-probe.so', 'libkeruba-plugin.so', 'musl.so')}
        else:
            row['output'] = ['file-mmap-ok']
            row['status'] = 0
        row['serial_sha256'] = {}
        for cpus in COUNTS:
            path = out / f'{name}-{cpus}'
            CHECK['verify_file'](path / boot, row['input_sha256'])
            if name == 'probe':
                for program, digest in row['programs'].items():
                    CHECK['verify_file'](path / 'build' / program, digest)
            row['serial_sha256'][str(cpus)] = {
                system: verify_guest(path / system, name, system, cpus) for system in ('linux', 'keruba')
            }
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path, help='new output directory, or an existing one for --review')
    parser.add_argument('--review', action='store_true', help='check the raw captures and repeat input hashes')
    args = parser.parse_args()
    out = args.out.expanduser().resolve()
    if not args.review:
        collect(out)
    report = review(out)
    dest = out / 'result.json'
    if args.review:
        require(json.loads(dest.read_text()) == report, 'observations or inputs changed')
    else:
        CHECK['write_json'](dest, report)
    print(f'PASS eight program boots ({dest})')


if __name__ == '__main__':
    try:
        main()
    except (OSError, KeyError, ValueError, TypeError, SMOKE['SmokeError'], subprocess.SubprocessError) as error:
        sys.exit(f'Program comparison failed: {error}')
