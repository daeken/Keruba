#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check AArch64 ext4 shared mappings and disk handoff between two kernels."""
import argparse
import json
from pathlib import Path
import runpy
import shutil
import stat
import subprocess

HERE = Path(__file__).resolve().parent
disk_shutdown_error = runpy.run_path(str(HERE.parent / 'disk_shutdown.py'))['disk_shutdown_error']
CONSOLE = runpy.run_path(str(HERE / 'console.py'))
SMOKE, REF, sha = (CONSOLE[key] for key in ('SMOKE', 'REF', 'sha'))
EXT4 = CONSOLE['BASE']['EXT4']
VDA_MAJOR = CONSOLE['DISK']['VDA_MAJOR']
PREFIX = b'EXT4-SHARED-'
STAGES = {
    'write': (b'mount-rw', b'aliases-and-io', b'private-and-fork', b'grow-with-mapped-header',
              b'sendfile-close-unlink', b'sync', b'unmount'),
    'read': (b'mount-rw', b'readback', b'unmount'),
}


def build_initramfs(out):
    clang = SMOKE['executable']('clang')
    linker = SMOKE['linker_for'](SMOKE['executable']('rustc'))
    obj, elf, archive = (out / name for name in ('probe.o', 'probe.elf', 'probe.cpio'))
    subprocess.run([clang, *REF.COMPILE, '-c', str(HERE / 'shared_disk.c'), '-o', str(obj)], check=True)
    subprocess.run([linker, *REF.LINK, '-o', str(elf), str(obj)], check=True)
    REF.elf_inventory(elf)
    archive.write_bytes(SMOKE['archive_init'](elf.read_bytes(), extra=[
        REF.Entry('dev', stat.S_IFDIR | 0o755),
        REF.Entry('dev/console', stat.S_IFCHR | 0o600, major=5, minor=1),
        REF.Entry('dev/vda', stat.S_IFBLK | 0o600, major=VDA_MAJOR, minor=0),
        REF.Entry('mnt', stat.S_IFDIR | 0o755),
    ]))
    return archive


def check_serial(raw, system, cpus, phase):
    if error := disk_shutdown_error(raw):
        raise RuntimeError(error)
    lines = raw.replace(b'\r', b'').splitlines()
    observed = [line for line in lines if line.startswith(PREFIX)]
    success = PREFIX + phase.upper().encode() + b'-PASS'
    expected = [PREFIX + b'STAGE ' + stage for stage in STAGES[phase]] + [success]
    if observed != expected:
        failure = next((line for line in observed if line.startswith(PREFIX + b'FAIL')), None)
        raise RuntimeError(failure.decode() if failure else f'incomplete probe output {observed!r}')
    boot = lines[:lines.index(expected[0])]
    shutdown = lines[lines.index(success) + 1:]
    if system == 'linux':
        count = f'smp: Brought up 1 node, {cpus} CPU' + ('s' if cpus > 1 else '')
        if not any(line.endswith(count.encode()) for line in boot):
            raise RuntimeError('Linux boot CPU count differs from the requested count')
        if not shutdown or not shutdown[-1].endswith(b'reboot: Power down'):
            raise RuntimeError('Linux did not power down after unmount')
    else:
        online = [line for line in boot if line.startswith(b'Keruba SMP online=')]
        if online != ([f'Keruba SMP online={cpus}'.encode()] if cpus > 1 else []):
            raise RuntimeError('Keruba boot CPU count differs from the requested count')
        if not shutdown or shutdown[-1] != b'Keruba power down':
            raise RuntimeError('Keruba did not power down after unmount')
        REF.check_keruba_shutdown(shutdown[:-1], cpus)


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + '\n')


def run_guest(out, qemu, kernel, archive, source, before, cpus, system, phase, timeout):
    out.mkdir()
    disk = out / 'data.img'
    shutil.copyfile(source, disk)
    if sha(disk) != before:
        raise RuntimeError(f'disk differs from its source in {out}')
    command = CONSOLE['NETWORK']['qemu_command'](qemu, kernel, str(archive), None, None, cpus=cpus)
    command.extend(CONSOLE['DISK']['block_options'](disk, readonly=False))
    command.extend(['-rtc', 'base=2025-01-01T00:00:00,clock=vm'])
    write_json(out / 'launch.json', {'argv': command, 'before_sha256': before})
    log = out / 'serial.bin'
    try:
        serial, stderr, status = SMOKE['boot'](command, timeout, out)
        write_json(out / 'status.json', status)
        if status != 0 or stderr:
            raise RuntimeError(f'QEMU failed with status {status}')
        check_serial(serial, system, cpus, phase)
    except (RuntimeError, REF.ObservationError, SMOKE['SmokeError']) as error:
        raise RuntimeError(f'{log}: {error}') from error
    report = EXT4['check'](disk)
    digest = sha(disk)
    if phase == 'write' and digest == before:
        raise RuntimeError(f'writer did not change its disk in {out}')
    print(f'PASS {system} {phase} with {cpus} CPU(s) ({log})', flush=True)
    return {'case': out.name, 'system': system, 'cpus': cpus, 'phase': phase,
            'before_sha256': before, 'after_sha256': digest, 'serial_sha256': sha(log),
            'e2fsck': report.splitlines()[-1]}


def run(args):
    out = args.out.expanduser().resolve()
    qemu = CONSOLE['qemu_binary']('qemu-system-aarch64')
    linux = CONSOLE['linux_image'](args.linux_image)
    keruba = None if args.linux_only else CONSOLE['keruba_image'](args.kernel)
    out.mkdir(mode=0o700, parents=True)
    archive = build_initramfs(out)
    pristine = out / 'pristine.img'
    pristine_sha = EXT4['create'](pristine, empty=True, modern=True, journal=True)
    shutil.copyfile(linux, out / 'linux.Image')
    if keruba is not None:
        shutil.copyfile(keruba, out / 'keruba.Image')

    counts = [args.cpus] if args.cpus is not None else [1, 4]
    orders = [('linux', 'linux')] if args.linux_only else [('keruba', 'linux'), ('linux', 'keruba')]
    boots = []
    for cpus in counts:
        for writer, reader in orders:
            case = f'{cpus}cpu-{writer}-to-{reader}'
            print(f'Checking ext4 handoff {case}', flush=True)
            write = run_guest(out / (case + '-write'), qemu, out / f'{writer}.Image', archive,
                              pristine, pristine_sha, cpus, writer, 'write', args.timeout)
            read = run_guest(out / (case + '-read'), qemu, out / f'{reader}.Image', archive,
                             out / write['case'] / 'data.img', write['after_sha256'],
                             cpus, reader, 'read', args.timeout)
            boots.extend((write, read))
    result = out / 'result.json'
    partial = args.linux_only or args.cpus is not None
    write_json(result, {'schema': 'keruba-arm64-ext4-shared/1', 'partial': partial, 'cpus': counts,
                        'kernels': {image.stem: sha(image) for image in out.glob('*.Image')},
                        'pristine_sha256': pristine_sha, 'initramfs_sha256': sha(archive),
                        'qemu_sha256': sha(Path(qemu)), 'boots': boots})
    scope = ' (Linux-only validation)' if args.linux_only else ' (single CPU count)' if partial else ''
    print(f'PASS {len(boots)} shared-mapping and persistence boots{scope} ({result})')


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new output directory for the initramfs, disk copies and boot logs')
    images = cli.add_mutually_exclusive_group()
    images.add_argument('--kernel', type=Path, help='prebuilt network-enabled large-root Keruba Image')
    images.add_argument('--linux-only', action='store_true', help='exercise both handoff phases on pinned Linux')
    cli.add_argument('--linux-image', type=Path, default=CONSOLE['LINUX'])
    cli.add_argument('--cpus', type=int, choices=(1, 4), help='CPU count (default: run both counts)')
    cli.add_argument('--timeout', type=int, default=90, help='seconds per boot')
    args = cli.parse_args(argv)
    if not 1 <= args.timeout <= 900:
        cli.error('choose a boot timeout between 1 and 900 seconds')
    try:
        run(args)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError, SMOKE['SmokeError']) as error:
        cli.exit(1, f'Ext4 shared mapping check failed: {error}\n')


if __name__ == '__main__':
    main()
