#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Collect and review x86-64 Alpine dynamic and private mapping probes."""
import argparse
from functools import partial
import json
from pathlib import Path
import runpy
import shutil
import stat
import struct
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
SHARED = ROOT / 'compat/alpine'
ALPINE = runpy.run_path(str(HERE / 'check.py'))
BASE, CHECK, X86 = (ALPINE[name] for name in ('BASE', 'CHECK', 'X86'))
SMOKE, DISK, REF = (CHECK[name] for name in ('SMOKE', 'DISK', 'REF'))
PROBE = runpy.run_path(str(SHARED / 'probe/run.py'))
X86_SMOKE = runpy.run_path(str(HERE.parent / 'check_smoke.py'))
COMPILER = runpy.run_path(str(HERE.parent / 'ext4/build.py'))
sha, require, write_json = (CHECK[name] for name in ('sha', 'require', 'write_json'))
verify_file = CHECK['verify_file']

COUNTS = (1, 4)
BOOT_INPUT = {'probe': 'probe/probe.img', 'mapper': 'mapper/initramfs.cpio'}
INPUT_FILES = (*BOOT_INPUT.values(), 'mapper/mapper.elf', 'probe/build/keruba-probe',
               'probe/build/libkeruba-probe.so', 'probe/build/libkeruba-plugin.so', 'probe/build/musl.so')
INPUT_SCHEMA = 'keruba-x86-alpine-program-inputs/1'
SCHEMA = 'keruba-x86-alpine-programs/1'
# A second prompt confirms the serial stream delivered the program's status
# before BusyBox shuts the VM down.
DRIVE = ((b':~# ', b'/usr/local/bin/keruba-probe; echo PROBE-STATUS=$?\n'),
         (b':~# ', b'exit\n'))
MAPPER_OUTPUT = b'file-mmap-ok\r\n'
MAPPER_EXIT = b'Attempted to kill init! exitcode=0x00000000'
MUSL_PATH = '/lib/ld-musl-x86_64.so.1'
MUSL_SHA = 'cc3e02006173e4d7c11c5d37deded8749cfe7786f71a70a5c87fa6f509714647'


def build_mapper(out, clang):
    out.mkdir()
    source = SHARED / 'mapper/mapper.c'
    start, obj, binary = (out / file for file in ('start.o', 'mapper.o', 'mapper.elf'))
    compile_flags = COMPILER['COMPILE']
    subprocess.run([clang, *compile_flags, '-c', str(HERE.parent / 'smoke/guest-start.S'), '-o', str(start)],
                   check=True)
    subprocess.run([clang, *compile_flags, '-I', str(HERE.parent / 'ext4'), '-c', str(source), '-o', str(obj)],
                   check=True)
    subprocess.run([COMPILER['default_linker'](), *COMPILER['LINK'], str(start), str(obj), '-o', str(binary)],
                   check=True)
    (out / 'initramfs.cpio').write_bytes(mapper_archive(COMPILER['static_elf'](binary)))


def mapper_archive(payload):
    # mov eax, 42; ret. The file ends within the first mapped page.
    instructions = b'\xb8\x2a\x00\x00\x00\xc3'
    return SMOKE['archive_init'](payload, [
        REF.Entry('code', stat.S_IFREG | 0o755, instructions),
        REF.Entry('proc', stat.S_IFDIR | 0o755),
    ])


def check_pie(path, interpreter=None):
    data = path.read_bytes()
    header = X86_SMOKE['ELF_HEADER']
    segment = X86_SMOKE['PROGRAM_HEADER']
    require(len(data) >= header.size, f'{path}: truncated ELF')
    ident, kind, machine, _, _, offset, _, _, size, stride, count, *_ = header.unpack_from(data)
    require(ident[:7] == b'\x7fELF\x02\x01\x01' and (kind, machine, size, stride) ==
            (3, 62, header.size, segment.size) and offset >= size and count > 0 and
            offset + stride * count <= len(data), f'{path}: expected x86-64 ET_DYN')
    interp = []
    tls = 0
    for index in range(count):
        kind, _, start, _, _, length, _, _ = segment.unpack_from(data, offset + stride * index)
        if kind == 3:
            interp.append(data[start:start + length])
        elif kind == 7:
            tls += 1
    require(interp == ([] if interpreter is None else [interpreter.encode() + b'\0']),
            f'{path}: wrong interpreter')
    require(tls == 1, f'{path}: missing TLS segment')


def input_manifest(directory):
    build = directory / 'probe/build'
    verify_file(build / 'musl.so', MUSL_SHA)
    check_pie(build / 'keruba-probe', MUSL_PATH)
    check_pie(build / 'libkeruba-probe.so')
    check_pie(build / 'libkeruba-plugin.so')
    mapper = COMPILER['static_elf'](directory / 'mapper/mapper.elf')
    require((directory / 'mapper/initramfs.cpio').read_bytes() == mapper_archive(mapper),
            'mapper archive differs from linked program')
    return {'schema': INPUT_SCHEMA, 'archive_sha256': BASE['SHA256'],
            'files': {name: sha(directory / name) for name in INPUT_FILES}}


def validate_inputs(directory):
    recorded = json.loads((directory / 'inputs.json').read_text())
    require(recorded == input_manifest(directory), 'probe inputs changed')
    return recorded


def prepare(directory, archive, clang):
    directory.mkdir(mode=0o700, parents=True)
    mini = BASE['MINI']
    serial = mini['INITTAB'].replace(b'ttyAMA0', b'ttyS0')
    format_archive = partial(mini['create_from_archive'], inittab=serial, tools=BASE['tools'], x86=True)
    PROBE['image'](directory / 'probe', archive, arch='x86_64', archive_sha=BASE['SHA256'],
                   clang=clang, create=format_archive)
    build_mapper(directory / 'mapper', clang)
    write_json(directory / 'inputs.json', input_manifest(directory))


def command(qemu, kernel, boot, name, cpus, accel):
    if name == 'probe':
        return DISK['fixture_command'](qemu, kernel, None, boot, root=True, readonly=True, cpus=cpus,
                                       x86=True, accel=accel)
    argv = X86['qemu_command'](qemu, kernel, boot, cpus=cpus, accel=accel)
    index = argv.index('-append') + 1
    argv[index] = argv[index].replace(' quiet ', ' ')
    return argv


def check_serial(serial, system, name, cpus, *, entry=None, archive_size=None):
    error = CHECK['disk_shutdown_error'](serial)
    require(error is None, error)
    lines = serial.splitlines()
    require(not any(text in serial for text in (b'FAIL ', b'panicked at', b' BUG: ', b'Oops:')),
            'unexpected guest diagnostic')
    if system == 'linux':
        require(f'Linux version {REF.LINUX_VERSION} '.encode() in serial, 'Linux version mismatch')
        count = f'smp: Brought up 1 node, {cpus} CPU' + ('s' if cpus > 1 else '')
        require(any(line.endswith(count.encode()) for line in lines), 'Linux CPU count mismatch')
    elif name == 'probe':
        require(serial.startswith(b'Keruba x86_64 / PVH ') and serial.endswith(b'Keruba power down\n'),
                'Keruba boot or shutdown missing')
        if cpus > 1:
            require(lines.count(f'Keruba SMP online={cpus}'.encode()) == 1 and
                    SMOKE['guest_workers_parked'](serial.decode().splitlines(), cpus),
                    'Keruba worker count mismatch')
        else:
            require(not any(line.startswith(b'Keruba SMP ') for line in lines), 'unexpected Keruba workers')

    if name == 'probe':
        require(PROBE['check_output'](serial) and b'Kernel panic' not in serial, 'PIE probe output mismatch')
        if system == 'linux':
            require(b'rootfstype=ext4 ro init=/sbin/init' in serial and
                    b'reboot: Power down' in lines[-1], 'Linux read-only root or shutdown missing')
        else:
            require(b'Keruba root /dev/vda ext4 read_only=true' in serial and
                    b'Keruba CPL3 /sbin/init entry=' in serial, 'Keruba read-only root or init missing')
    elif system == 'linux':
        require(serial.splitlines(keepends=True).count(MAPPER_OUTPUT) == 1 and
                serial.count(b'Attempted to kill init!') == 1 and
                any(line.endswith(MAPPER_EXIT) for line in serial.partition(MAPPER_OUTPUT)[2].splitlines()),
                'Linux private file mapping or PID 1 status mismatch')
    else:
        X86_SMOKE['check_keruba'](serial, archive_size, entry, MAPPER_OUTPUT, cpus=cpus)


def measure(case, argv, name, timeout):
    case.mkdir(parents=True)
    drive = DRIVE if name == 'probe' else ()
    (case / 'stdin.bin').write_bytes(b''.join(data for _, data in drive))
    _, _, status = SMOKE['boot'](argv, timeout, case, drive=drive)
    write_json(case / 'process.json', {'argv': argv, 'status': status})


def inspect(case, argv, name, system, cpus, *, entry=None, archive_size=None):
    process = json.loads((case / 'process.json').read_text())
    require(process['argv'] == argv, f'{case}: QEMU invocation mismatch')
    status = process['status']
    require(type(status) is int and status == 0, f'{case}: QEMU status {status}')
    require(not (case / 'qemu-stderr.bin').read_bytes(), f'{case}: unexpected QEMU diagnostic')
    expected_input = b''.join(data for _, data in DRIVE) if name == 'probe' else b''
    require((case / 'stdin.bin').read_bytes() == expected_input, f'{case}: unexpected serial input')
    check_serial((case / 'serial.bin').read_bytes(), system, name, cpus,
                 entry=entry, archive_size=archive_size)
    return {file: sha(case / file) for file in ('serial.bin', 'qemu-stderr.bin', 'stdin.bin', 'process.json')}


def snapshot_inputs(source, dest):
    validate_inputs(source)
    for name in (*INPUT_FILES, 'inputs.json'):
        target = dest / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source / name, target)


def run(args, out):
    inputs = out / 'inputs'
    if not args.review:
        out.mkdir(mode=0o700, parents=True)
        snapshot_inputs(args.inputs.expanduser(), inputs)
        qemu = SMOKE['executable'](args.qemu)
        version = subprocess.check_output([qemu, '--version'], text=True).splitlines()[0]
        write_json(out / 'machine.json', {'qemu': qemu, 'version': version, 'sha256': sha(Path(qemu)),
                                         'cpus': [args.cpus] if args.cpus else list(COUNTS), 'accel': args.accel})
        for name, kernel in (('linux', args.linux_image), ('probe', args.kernel), ('mapper', args.mapper_kernel)):
            shutil.copyfile(kernel.expanduser(), out / f'{name}.Image')
    manifest = validate_inputs(inputs)
    machine = json.loads((out / 'machine.json').read_text())
    qemu, cpus, accel = (machine[name] for name in ('qemu', 'cpus', 'accel'))
    require(cpus in ([1], [4], [1, 4]) and accel in ('kvm', 'tcg'), 'unexpected q35 test profile')
    verify_file(Path(qemu), machine['sha256'])
    require(machine['version'] == subprocess.check_output([qemu, '--version'], text=True).splitlines()[0],
            'QEMU version mismatch')
    kernels = {name: sha(out / f'{name}.Image') for name in ('linux', 'probe', 'mapper')}
    require(kernels['linux'] == X86['LINUX_SHA'], 'unexpected Linux reference image')
    filesystem = BASE['MINI']['EXT4']['check']
    disk = inputs / BOOT_INPUT['probe']
    filesystem(disk, x86=True)
    entry = struct.unpack_from('<Q', COMPILER['static_elf'](inputs / 'mapper/mapper.elf'), 24)[0]
    results = {}
    for name, relative in BOOT_INPUT.items():
        boot = inputs / relative
        for count in cpus:
            for system in ('linux', 'keruba'):
                label = f'{name}-{count}/{system}'
                case = out / label
                kernel = out / f'{name if system == "keruba" else "linux"}.Image'
                argv = command(qemu, kernel, boot, name, count, accel)
                if not args.review:
                    print(f'Running {label}', flush=True)
                    measure(case, argv, name, args.timeout)
                results[label] = inspect(case, argv, name, system, count, entry=entry, archive_size=boot.stat().st_size)
    for name, digest in kernels.items():
        verify_file(out / f'{name}.Image', digest)
    require(validate_inputs(inputs) == manifest, 'boot inputs changed during the run')
    report = {'schema': SCHEMA, 'inputs': manifest, 'kernels': kernels, 'machine': machine, 'boots': results}
    report_path = out / 'result.json'
    if args.review:
        require(json.loads(report_path.read_text()) == report, 'observations or inputs changed')
    else:
        write_json(report_path, report)
    print(f'PASS {len(results)} program boots ({report_path})')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path, nargs='?', help='new evidence directory, or existing one for --review')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--prepare', type=Path, help='create pinned probe inputs without booting a guest')
    mode.add_argument('--review', action='store_true', help='recheck an existing evidence directory')
    parser.add_argument('--archive', type=Path, default=BASE['CACHE'] / BASE['ARCHIVE'])
    parser.add_argument('--clang', default='clang')
    parser.add_argument('--inputs', type=Path, help='directory created by --prepare')
    parser.add_argument('--kernel', type=Path, help='Keruba PVH ELF built with --x86_64 --disk')
    parser.add_argument('--mapper-kernel', type=Path, help='Keruba PVH ELF built with --x86_64')
    parser.add_argument('--linux-image', type=Path, default=X86['GUESTBIN'] / 'bzImage')
    parser.add_argument('--qemu', default=X86['DEFAULT_QEMU'])
    parser.add_argument('--accel', choices=('kvm', 'tcg'), default=X86['DEFAULT_ACCEL'])
    parser.add_argument('--cpus', choices=COUNTS, type=int, help='default: both')
    parser.add_argument('--timeout', type=int, default=180, help='seconds per guest')
    args = parser.parse_args()
    if not 1 <= args.timeout <= 900:
        parser.error('choose a per-guest timeout between 1 and 900 seconds')
    if args.prepare is None and (args.out is None or
                                 not args.review and not all((args.inputs, args.kernel, args.mapper_kernel))):
        parser.error('supply out with --review, or out with --inputs, --kernel and --mapper-kernel')
    try:
        if args.prepare is not None:
            directory = args.prepare.expanduser().resolve()
            prepare(directory, args.archive, args.clang)
            print(f'Prepared x86-64 Alpine probes ({directory})')
        else:
            run(args, args.out.expanduser().resolve())
    except (OSError, ValueError, RuntimeError, KeyError, TypeError, SMOKE['SmokeError'], X86_SMOKE['SmokeError'],
            subprocess.SubprocessError) as error:
        parser.exit(1, f'x86-64 Alpine program comparison failed: {error}\n')


if __name__ == '__main__':
    main()
