#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check native Ubuntu Base and exchange a dpkg installation between x86-64 kernels."""
import argparse
from functools import partial
import json
from pathlib import Path
import runpy
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
PACKAGES = runpy.run_path(str(ROOT / 'compat/ubuntu/packages.py'))
CHECK, SMOKE = PACKAGES['CHECK'], PACKAGES['SMOKE']
IMAGES = runpy.run_path(str(HERE / 'images.py'))
X86 = IMAGES['X86']
require, sha, write_json = (PACKAGES[name] for name in ('require', 'sha', 'write_json'))
LINUX = Path.home() / 'keruba-oracle/x86_64/distro/bzImage'
LINUX_SHA = '8a666e952fbc3f0a646c3c080f4fa04efff23da1200c13f06b1ae4d8f398d32b'
BASE_SHA = IMAGES['PROFILES']['base'].disk_sha256
SCHEMA = 'keruba-ubuntu-base-amd64/1'
KERNELS = {'keruba': 'keruba.elf', 'linux': 'linux.bzImage'}
PREAMBLE = (CHECK['identity_probe']('x86_64') + CHECK['OBSERVE']
            + "printf 'dpkg-arch='\n/usr/bin/dpkg --print-architecture\n")


def command(qemu, kernel, disk, cpus):
    argv = X86['qemu_command'](qemu, kernel, None, cpus=cpus, accel='kvm', network=True,
                               disk=disk, root=True)
    # Keep Linux's CPU, init and ext4 shutdown messages on the serial port.
    index = argv.index('-append') + 1
    argv[index] = argv[index].replace(' quiet ', ' ')
    return [*argv, '-rtc', 'base=2025-01-01T00:00:00,clock=vm']


def drive(phase):
    return PACKAGES['drive'](phase, preamble=PREAMBLE)


def check_serial(raw, system, cpus, phase):
    release = CHECK['CONSOLE']['KERUBA_RELEASE'] if system == 'keruba' else PACKAGES['REF'].LINUX_VERSION
    prefix = CHECK['base_observations'](f'Linux {release} x86_64', 'amd64') + ['dpkg-arch=amd64']
    PACKAGES['check_serial'](raw, system, cpus, phase, entry='CPL3', prefix=prefix)

    boot = raw.replace(b'\r', b'').partition(b'\nUBUNTU-BEGIN\n')[0].splitlines()
    if system == 'keruba':
        require(sum(line.startswith(b'Keruba x86_64 / PVH 0x') for line in boot) == 1,
                'missing or duplicated Keruba PVH boot')
        online = [line for line in boot if line.startswith(b'Keruba SMP online=')]
        require(online == ([b'Keruba SMP online=4'] if cpus == 4 else []),
                'Keruba boot CPU count differs from the requested count')


def qemu_version(qemu):
    return subprocess.check_output([qemu, '--version'], text=True).partition('\n')[0]


def keruba_kernel(path):
    if path is None:
        build = subprocess.check_output(
            ['bash', 'scripts/linux_build.sh', '--x86_64', '--network', '--large-root'],
            cwd=ROOT, text=True)
        path = Path(build.splitlines()[-1])
    return path.expanduser().resolve(strict=True)


def prepare(args, out):
    qemu = SMOKE['executable'](args.qemu)
    linux = args.linux_image.expanduser().resolve(strict=True)
    require(sha(linux) == LINUX_SHA, f'unexpected SHA-256 for the reference Linux bzImage: {linux}')
    keruba = keruba_kernel(args.kernel)
    out.mkdir(mode=0o700, parents=True)
    IMAGES['prepare_disk']('base', out / 'base.img', args.disk)
    for system, source in (('linux', linux), ('keruba', keruba)):
        shutil.copyfile(source, out / KERNELS[system])
    write_json(out / 'machine.json', {'qemu': qemu, 'qemu_sha256': sha(Path(qemu)),
                                     'qemu_version': qemu_version(qemu), 'accel': 'kvm',
                                     'cpus': [args.cpus] if args.cpus else [1, 4]})


def run(args):
    out = args.out.expanduser().resolve()
    if not args.review:
        prepare(args, out)
    machine = json.loads((out / 'machine.json').read_text())
    qemu, cpus = machine['qemu'], machine['cpus']
    require(cpus in ([1], [4], [1, 4]) and machine['accel'] == 'kvm', 'unexpected QEMU boot plan')
    require(sha(Path(qemu)) == machine['qemu_sha256'], 'QEMU executable digest changed')
    require(qemu_version(qemu) == machine['qemu_version'], 'QEMU version changed')
    kernels = {system: out / filename for system, filename in KERNELS.items()}
    kernel_sha = {system: sha(path) for system, path in kernels.items()}
    require(kernel_sha['linux'] == LINUX_SHA, 'unexpected reference Linux bzImage SHA-256')
    base = out / 'base.img'
    require(sha(base) == BASE_SHA, 'unexpected pristine Ubuntu Base disk SHA-256')
    boots = PACKAGES['run_cases'](
        out, kernels, cpus, BASE_SHA, args.timeout, review=args.review,
        command_for=partial(command, qemu), requests_for=drive, validate=check_serial,
        filesystem_check=partial(IMAGES['check'], 'base'))
    require(sha(base) == BASE_SHA, 'pristine Ubuntu Base disk changed during the run')
    for system, path in kernels.items():
        require(sha(path) == kernel_sha[system], f'{system} kernel changed during the run')

    results = {'schema': SCHEMA, 'base_sha256': BASE_SHA, 'kernel_sha256': kernel_sha,
               'qemu_sha256': machine['qemu_sha256'], 'qemu_version': machine['qemu_version'],
               'accel': machine['accel'], 'cpus': cpus, 'boots': boots}
    report = out / 'result.json'
    if args.review:
        require(results == json.loads(report.read_text()), 'record changed on independent review')
    else:
        write_json(report, results)
    print(f'PASS {len(boots)} x86-64 Ubuntu Base package boots and filesystem checks ({report})')


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new directory for captures or a retained run for --review')
    cli.add_argument('--review', action='store_true', help='validate retained boots and rerun e2fsck')
    cli.add_argument('--cpus', type=int, choices=(1, 4), help='CPU count (default: both)')
    cli.add_argument('--disk', type=Path, help='pristine Ubuntu Base image (default: build offline)')
    cli.add_argument('--kernel', type=Path, help='prebuilt network-enabled x86-64 Keruba PVH ELF with large-root')
    cli.add_argument('--linux-image', type=Path, default=LINUX)
    cli.add_argument('--qemu', default=X86['DEFAULT_QEMU'])
    cli.add_argument('--timeout', type=int, default=240, help='seconds per boot')
    args = cli.parse_args(argv)
    if not 1 <= args.timeout <= 900:
        cli.error('choose a boot timeout between 1 and 900 seconds')
    try:
        run(args)
    except (SMOKE['SmokeError'], OSError, RuntimeError, ValueError, TypeError, KeyError,
            subprocess.SubprocessError) as exc:
        cli.exit(1, f'x86-64 Ubuntu Base check failed: {exc}\n')


if __name__ == '__main__':
    main()
