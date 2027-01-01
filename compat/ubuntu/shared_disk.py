#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check ext4 shared mappings and hand a disk between Keruba and Linux."""
import argparse
import json
from pathlib import Path
import re
import runpy
import shutil
import stat
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
disk_shutdown_error = runpy.run_path(str(HERE.parent / 'disk_shutdown.py'))['disk_shutdown_error']
CONSOLE = runpy.run_path(str(HERE / 'console.py'))
SMOKE, REF, DISK, sha = (CONSOLE[key] for key in ('SMOKE', 'REF', 'DISK', 'sha'))
EXT4 = CONSOLE['BASE']['EXT4']
X86 = DISK['X86']
PROBE = runpy.run_path(str(HERE.parent / 'ext4/probe.py'))
PREFIX = b'EXT4-SHARED-'
STAGES = {
    'write': (b'mounted-rw', b'aliases-and-io', b'private-and-fork', b'grow-with-mapped-header',
              b'sendfile-close-unlink', b'sync', b'create-513-links', b'unmounted'),
    'read': (b'mounted-rw', b'readback', b'verify-513-links', b'unmounted'),
}
FAILURE = re.compile(rb'Kernel panic|Keruba (?:panic|kernel (?:panic|trap)|boot refused)|Attempted to kill init|Unable to handle kernel|'
                     rb'Internal error:|Call trace:|Oops:|BUG:|EXT4-fs error')
RTC = 'base=2025-01-01T00:00:00,clock=vm'


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def archive_bytes(elf):
    return SMOKE['archive_init'](elf, extra=[
        REF.Entry('dev', stat.S_IFDIR | 0o755),
        REF.Entry('dev/console', stat.S_IFCHR | 0o600, major=5, minor=1),
        REF.Entry('dev/vda', stat.S_IFBLK | 0o600, major=DISK['VDA_MAJOR'], minor=0),
        REF.Entry('mnt', stat.S_IFDIR | 0o755),
    ])


def build_initramfs(out, *, x86=False):
    clang = SMOKE['executable']('clang')
    elf = PROBE['build_guest'](out, clang, REF, HERE / 'shared_disk.c', x86=x86)
    archive = out / 'probe.cpio'
    archive.write_bytes(archive_bytes(elf))
    return archive


def check_initramfs(archive, *, x86):
    data = archive.read_bytes()
    # The first newc entry is init. Its size field occupies bytes 54 to 61,
    # and its NUL-terminated name takes the data offset up to 116.
    require(data.startswith(b'070701') and data[110:115] == b'init\0', 'missing init in probe archive')
    size = int(data[54:62], 16)
    elf = data[116:116 + size]
    machine = 62 if x86 else 183
    require(len(elf) >= 64 and elf.startswith(b'\x7fELF\x02\x01\x01')
            and elf[16:20] == b'\x02\0' + machine.to_bytes(2, 'little'),
            'wrong executable architecture in probe archive')
    require(data == archive_bytes(elf), 'unexpected entries or data in probe archive')


def check_serial(raw, system, cpus, phase, *, x86=False):
    if error := disk_shutdown_error(raw):
        raise RuntimeError(error)
    require(not FAILURE.search(raw), 'unexpected kernel failure in serial output')
    require(raw.endswith(b'\n'), 'incomplete serial line')
    lines = [line.removesuffix(b'\r') for line in raw[:-1].split(b'\n')]
    require(all(b'\r' not in line for line in lines), 'embedded carriage return in serial output')
    observed = [line for line in lines if line.startswith(PREFIX)]
    success = PREFIX + phase.upper().encode() + b'-PASS'
    expected = [PREFIX + b'STAGE ' + stage for stage in STAGES[phase]] + [success]
    if observed != expected:
        failure = next((line for line in observed if line.startswith(PREFIX + b'FAIL')), None)
        raise RuntimeError(failure.decode(errors='replace') if failure else f'incomplete probe output {observed!r}')
    boot = lines[:lines.index(expected[0])]
    shutdown = lines[lines.index(success) + 1:]
    if system == 'linux':
        version = f'Linux version {REF.LINUX_VERSION} '.encode()
        require(sum(version in line for line in boot) == 1, 'missing or duplicated Linux reference boot')
        count = f'smp: Brought up 1 node, {cpus} CPU' + ('s' if cpus > 1 else '')
        counts = [line for line in boot if b'smp: Brought up ' in line]
        require(len(counts) == 1 and counts[0].endswith(count.encode()),
                'Linux boot CPU count differs from the requested count')
        power = b'reboot: Power down'
        require(shutdown and shutdown[-1].endswith(power) and sum(power in line for line in lines) == 1,
                'Linux did not power down after unmount')
    else:
        platform, level = (b'x86_64 / PVH', b'CPL3') if x86 else (b'arm64 / FDT', b'EL0')
        starts = [line for line in lines if line.startswith((b'Keruba x86_64 /', b'Keruba arm64 /'))]
        entries = [line for line in lines if line.startswith((b'Keruba CPL3 /', b'Keruba EL0 /'))]
        require(len(boot) >= 2 and starts == [boot[0]]
                and re.fullmatch(rb'Keruba ' + platform + rb' 0x[0-9a-f]+', boot[0])
                and len(entries) == 1 and entries[0] in boot
                and re.fullmatch(rb'Keruba ' + level + rb' /init entry=0x[0-9a-f]+ sp=0x[0-9a-f]+', entries[0]),
                'missing or duplicated Keruba architecture boot or init entry')
        online = [line for line in boot if line.startswith(b'Keruba SMP online=')]
        require(online == ([f'Keruba SMP online={cpus}'.encode()] if cpus > 1 else []),
                'Keruba boot CPU count differs from the requested count')
        require(shutdown and shutdown[-1] == b'Keruba power down'
                and lines.count(b'Keruba power down') == 1, 'Keruba did not power down after unmount')
        REF.check_keruba_shutdown(shutdown[:-1], cpus)


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + '\n')


def read_json(path):
    return json.loads(path.read_text())


def launch(machine, system, cpus, case, before):
    origin = Path(machine['origin'])
    kernel = origin / f'{system}.Image'
    archive = origin / 'probe.cpio'
    disk = origin / case / 'data.img'
    qemu = machine['qemu']
    if machine.get('dynamic_disk', False):
        command = DISK['qemu_command'](qemu, kernel, archive, disk, cpus=cpus,
                                       x86=machine['x86_64'], accel=machine['accel'])
        command[command.index('-m') + 1] = '2048M'
        append = command.index('-append') + 1
        command[append] = command[append].replace(' quiet ', ' ')
    elif machine['x86_64']:
        command = X86['qemu_command'](qemu, kernel, archive, cpus=cpus, accel=machine['accel'],
                                      network=True, disk=disk)
        append = command.index('-append') + 1
        command[append] = command[append].replace(' quiet ', ' ')
    else:
        command = CONSOLE['NETWORK']['qemu_command'](qemu, kernel, str(archive), None, None, cpus=cpus)
        command.extend(DISK['block_options'](disk, readonly=False))
    command.extend(['-rtc', RTC])
    return {'argv': command, 'before_sha256': before}


def boot_guest(case, source, request, timeout):
    case.mkdir()
    disk = case / 'data.img'
    shutil.copyfile(source, disk)
    require(sha(disk) == request['before_sha256'], f'disk differs from its source in {case}')
    write_json(case / 'launch.json', request)
    try:
        _, _, status = SMOKE['boot'](request['argv'], timeout, case)
    except SMOKE['SmokeError'] as error:
        raise RuntimeError(f'{case / "serial.bin"}: {error}') from error
    write_json(case / 'status.json', status)


def inspect_guest(case, request, system, cpus, phase, *, x86, native, review):
    disk, log, fsck = (case / filename for filename in ('data.img', 'serial.bin', 'e2fsck.log'))
    try:
        require(read_json(case / 'launch.json') == request, 'wrong QEMU command or input disk')
        require((case / 'status.json').read_bytes() == b'0\n', 'QEMU did not exit successfully')
        stderr = case / 'qemu-stderr.bin'
        require(not stderr.read_bytes(), f'QEMU emitted diagnostics in {stderr}')
        check_serial(log.read_bytes(), system, cpus, phase, x86=x86)
        report = EXT4['check'](disk, native=native)
        digest = sha(disk)
        before = request['before_sha256']
        require(phase != 'write' or digest != before, 'writer did not change its disk')
        if review:
            saved = fsck.read_text().splitlines()[-1]
            require(saved.partition(': ')[2] == report.splitlines()[-1].partition(': ')[2],
                    'e2fsck summary differs from the recorded check')
        else:
            fsck.write_text(report)
            saved = report.splitlines()[-1]
    except (RuntimeError, REF.ObservationError) as error:
        raise RuntimeError(f'{log}: {error}') from error
    print(f'PASS {system} {phase} with {cpus} CPU(s) ({log})', flush=True)
    return {'case': case.name, 'system': system, 'cpus': cpus, 'phase': phase,
            'before_sha256': before, 'after_sha256': digest, 'serial_sha256': sha(log),
            'e2fsck': saved, 'e2fsck_sha256': sha(fsck)}


def linux_pin(x86):
    return X86['LINUX_SHA'] if x86 else REF.LINUX_IMAGE_SHA


def prepare(args, out, native):
    x86 = args.x86_64
    qemu = (SMOKE['executable'](args.qemu or X86['DEFAULT_QEMU']) if x86
            else CONSOLE['qemu_binary'](args.qemu or 'qemu-system-aarch64'))
    default_linux = X86['GUESTBIN'] / 'bzImage' if x86 else CONSOLE['LINUX']
    linux = (args.linux_image or default_linux).expanduser().resolve(strict=True)
    require(sha(linux) == linux_pin(x86), f'unexpected SHA-256 for the reference Linux kernel: {linux}')
    keruba = args.kernel
    if not args.linux_only and x86 and keruba is None:
        build = subprocess.check_output(
            ['bash', 'scripts/linux_build.sh', '--x86_64', '--network', '--large-root'], cwd=ROOT, text=True)
        keruba = Path(build.splitlines()[-1])
    if not args.linux_only:
        keruba = CONSOLE['keruba_image'](keruba)
    out.mkdir(mode=0o700, parents=True)
    if args.initramfs is None:
        build_initramfs(out, x86=x86)
    else:
        shutil.copyfile(args.initramfs.expanduser(), out / 'probe.cpio')
    pristine = out / 'pristine.img'
    if args.disk is None:
        EXT4['create'](pristine, empty=True, modern=True, journal=True, x86=x86, native=native)
    else:
        shutil.copyfile(args.disk.expanduser(), pristine)
    shutil.copyfile(linux, out / 'linux.Image')
    if keruba is not None:
        shutil.copyfile(keruba, out / 'keruba.Image')
    machine = {'origin': str(out), 'x86_64': x86, 'accel': args.accel or (X86['DEFAULT_ACCEL'] if x86 else 'tcg'),
               'qemu': qemu, 'qemu_sha256': sha(Path(qemu)), 'linux_only': args.linux_only,
               'cpus': [args.cpus] if args.cpus is not None else [1, 4]}
    if getattr(args, 'dynamic_disk', False):
        machine['dynamic_disk'] = True
    write_json(out / 'machine.json', machine)
    return machine


def verify_pristine(path, native):
    with path.open('rb') as image:
        image.seek(1024 + 0x5c)  # s_feature_compat
        require(int.from_bytes(image.read(4), 'little') & 0x4, 'the pristine ext4 disk must have a journal')
    EXT4['check'](path, native=native)
    return sha(path)


def run(args):
    out = args.out.expanduser().resolve()
    if args.build_initramfs:
        out.mkdir(mode=0o700, parents=True)
        print(build_initramfs(out, x86=args.x86_64))
        return

    if args.review:
        machine = read_json(out / 'machine.json')
        x86, counts = machine['x86_64'], machine['cpus']
        require(type(x86) is bool and type(machine['linux_only']) is bool
                and type(machine.get('dynamic_disk', False)) is bool
                and counts in ([1], [4], [1, 4]) and all(type(n) is int for n in counts)
                and machine['accel'] in (('tcg', 'kvm') if x86 else ('tcg',))
                and Path(machine['origin']).is_absolute() and Path(machine['qemu']).is_absolute()
                and re.fullmatch(r'[0-9a-f]{64}', machine['qemu_sha256']), 'invalid machine metadata')
        require(not args.x86_64 or x86, 'the recorded run is on AArch64')
        native = args.native_tools or EXT4['use_native'](x86)
    else:
        native = args.native_tools or EXT4['use_native'](args.x86_64)
        machine = prepare(args, out, native)
        x86 = args.x86_64

    archive = out / 'probe.cpio'
    check_initramfs(archive, x86=x86)
    archive_sha = sha(archive)
    pristine = out / 'pristine.img'
    pristine_sha = verify_pristine(pristine, native)
    counts = machine['cpus']
    linux_only = machine['linux_only']
    systems = ('linux',) if linux_only else ('linux', 'keruba')
    kernels = {system: sha(out / f'{system}.Image') for system in systems}
    require(kernels['linux'] == linux_pin(x86), 'unexpected retained Linux kernel SHA-256')
    orders = [('linux', 'linux')] if linux_only else [('keruba', 'linux'), ('linux', 'keruba')]
    boots = []
    for cpus in counts:
        for writer, reader in orders:
            prefix = f'{cpus}cpu-{writer}-to-{reader}'
            print(f'Checking ext4 handoff {prefix}', flush=True)
            source, before = pristine, pristine_sha
            for phase, system in (('write', writer), ('read', reader)):
                case = out / f'{prefix}-{phase}'
                request = launch(machine, system, cpus, case.name, before)
                if not args.review:
                    boot_guest(case, source, request, args.timeout)
                item = inspect_guest(case, request, system, cpus, phase, x86=x86, native=native, review=args.review)
                boots.append(item)
                source, before = case / 'data.img', item['after_sha256']
    require(sha(archive) == archive_sha and sha(pristine) == pristine_sha
            and all(sha(out / f'{system}.Image') == digest for system, digest in kernels.items()),
            'a captured input changed during the check')
    result = out / 'result.json'
    partial = linux_only or len(counts) == 1
    arch = 'x86_64' if x86 else 'arm64'
    record = {'schema': f'keruba-{arch}-ext4-shared/2', 'partial': partial, 'cpus': counts,
              'kernels': kernels, 'pristine_sha256': pristine_sha, 'initramfs_sha256': archive_sha,
              'qemu_sha256': machine['qemu_sha256'], 'accel': machine['accel'], 'boots': boots}
    if args.review:
        require(record == read_json(result), 'result changed on review')
    else:
        write_json(result, record)
    scope = ' (Linux-only validation)' if linux_only else ' (single CPU count)' if partial else ''
    print(f'PASS {len(boots)} shared-mapping and persistence boots{scope} ({result})')


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new output directory, or retained directory for --review')
    modes = cli.add_mutually_exclusive_group()
    modes.add_argument('--review', action='store_true', help='validate retained boots and rerun e2fsck')
    modes.add_argument('--build-initramfs', action='store_true', help='build only the probe archive')
    X86['options'](cli)
    cli.add_argument('--qemu', help='architecture-specific QEMU executable')
    images = cli.add_mutually_exclusive_group()
    images.add_argument('--kernel', type=Path, help='prebuilt Keruba kernel (default profile: network large-root)')
    cli.add_argument('--dynamic-disk', action='store_true',
                     help='run a prebuilt dynamic-disk kernel with 2 GiB and only a block device')
    images.add_argument('--linux-only', action='store_true', help='exercise both handoff phases on pinned Linux')
    cli.add_argument('--linux-image', type=Path, help='override the path to the pinned Linux kernel')
    cli.add_argument('--initramfs', type=Path, help='prebuilt probe.cpio from --build-initramfs')
    cli.add_argument('--disk', type=Path, help='pristine journaled ext4 disk to copy (default: build offline)')
    cli.add_argument('--native-tools', action='store_true', help='use e2fsprogs from PATH')
    cli.add_argument('--cpus', type=int, choices=(1, 4), help='CPU count (default: run both counts)')
    cli.add_argument('--timeout', type=int, default=90, help='seconds per boot')
    args = cli.parse_args(argv)
    if not 1 <= args.timeout <= 900:
        cli.error('choose a boot timeout between 1 and 900 seconds')
    if args.review or args.build_initramfs:
        if any((args.accel, args.qemu, args.kernel, args.linux_only, args.linux_image,
                args.initramfs, args.disk, args.cpus, args.dynamic_disk)):
            cli.error('boot options require a new guest run')
    elif args.dynamic_disk and not args.kernel:
        cli.error('--dynamic-disk requires --kernel')
    elif args.accel and not args.x86_64:
        cli.error('--accel requires --x86_64')
    try:
        run(args)
    except (OSError, RuntimeError, ValueError, TypeError, KeyError, IndexError, subprocess.SubprocessError,
            REF.RunError, SMOKE['SmokeError']) as error:
        cli.exit(1, f'Ext4 shared mapping check failed: {error}\n')


if __name__ == '__main__':
    main()
