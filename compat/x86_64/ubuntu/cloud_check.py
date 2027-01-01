#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check fresh x86-64 systemd boots and cross-kernel Ubuntu Server disk handoffs."""
import argparse
from functools import partial
import json
import re
from pathlib import Path
import runpy
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
BOOT = runpy.run_path(str(HERE / 'boot.py'))
BASE, IMAGES, CHECK, SMOKE = (BOOT[name] for name in ('BASE', 'IMAGES', 'CLOUD', 'SMOKE'))
HANDOFF = runpy.run_path(str(BOOT['ROOT'] / 'compat/ubuntu/cloud_handoff.py'))
SERVICE = CHECK['SERVER']
CONSOLE = CHECK['CONSOLE']
require, sha, write_json = (BASE[k] for k in ('require', 'sha', 'write_json'))
SCHEMA = 'keruba-ubuntu-systemd-amd64/1'
NATIVE = CHECK['Platform']('x86_64', 'amd64', 'CPL3', 623, 33117904)
COUNTS, SYSTEMS = (1, 4), ('linux', 'keruba')
PROFILES = ('cloud', 'server', 'console')


def console_drive():
    commands = (*CHECK['START'], CHECK['PID'], CHECK['IDENTITY'].replace(b'aarch64', b'x86_64'),
                CHECK['COMMANDS'][0], CHECK['COMMANDS'][-1], b"echo 'CLOUD-CHECK END'", b'exit 0')
    return [(CONSOLE['PROMPT'], line + b'\n') for line in commands]


def check_console(raw, system, cpus):
    lines = CHECK['serial_lines'](raw)
    started, stopped = CHECK['check_transport'](lines, system, cpus, platform=NATIVE)
    prefix = CHECK['PROBE_PREFIX']
    fields = [line.removeprefix(prefix) for line in lines if line.startswith(prefix)]
    uname = CONSOLE['identity'](system, machine=NATIVE.machine)
    require(fields == ['BEGIN', 'shell=interactive-tty-root', 'release=Ubuntu 26.04.1 LTS',
                       'pid1=systemd', f'uname={uname}', 'journal=active', 'job-control=ok', 'END'],
            f'unexpected console observations: {fields!r}')
    require(started < lines.index(prefix + 'BEGIN') < lines.index(prefix + 'END') < stopped,
            'shell ran outside the console service')
    return {'observations': fields, 'warnings': [line for line in lines if CHECK['WARNINGS'].search(line)]}


def preflight(args, out):
    qemu = SMOKE['executable'](args.qemu)
    linux = args.linux_image.expanduser().resolve(strict=True)
    require(sha(linux) == BASE['LINUX_SHA'], 'unexpected Linux distro reference')
    kernel = BOOT['keruba'](args.profile, args.kernel)
    out.mkdir(mode=0o700, parents=True)
    IMAGES['prepare_disk'](args.profile, out / 'pristine.img', args.disk)
    for system, source in [('linux', linux), ('keruba', kernel)]:
        shutil.copyfile(source, out / BASE['KERNELS'][system])
    write_json(out / 'machine.json', {
        'ram_mib': getattr(args, 'ram_mib', None) or 512,
        'schema': SCHEMA, 'profile': args.profile, 'cpus': [args.cpus] if args.cpus else list(COUNTS),
        'qemu': qemu, 'qemu_sha256': sha(Path(qemu)), 'version': BASE['qemu_version'](qemu), 'accel': 'kvm',
    })


def check_ram(boot, memory):
    """A completed shell alone cannot show the kernel used the requested RAM."""
    maps = [line for line in boot if line.startswith('Keruba RAM ')]
    require(len(maps) == 1, 'missing or repeated runtime memory inventory')
    match = re.fullmatch(r'Keruba RAM total=(\d+) reserved=(\d+) metadata=(\d+) managed=(\d+) '
                         r'ranges=(\d+) first=(0x[0-9a-f]+)', maps[0])
    require(match, 'invalid runtime memory inventory')
    total, reserved, metadata, managed, ranges, first = (int(v, 0) for v in match.groups())
    expected = memory << 20
    require(expected - (2 << 20) < total < expected and 1 <= ranges <= 64 and
            reserved + metadata + managed == total and
            all(v > 0 and v % 4096 == 0 for v in (reserved, metadata, managed, first)) and
            (memory < 4096 or first >= 1 << 32), 'wrong runtime memory inventory')


def exercise(out, machine, cpus, system, source, digest, timeout, *, review, previous=None):
    profile = machine['profile']
    case = out / (f'{cpus}cpu-{previous}-to-{system}' if previous else f'{cpus}cpu-{system}')
    disk = case / 'root.img'
    kernel = out / BASE['KERNELS'][system]
    memory = machine.get('ram_mib', 512)
    command = BOOT['command'](profile, machine['qemu'], kernel, disk, cpus, ram_mib=memory)
    check_disk = partial(IMAGES['check'], profile)
    print(f'Checking {profile} {case.name}', flush=True)
    if profile == 'server':
        if not review:
            SERVICE['boot_case'](case, source, command, timeout)
        result = SERVICE['inspect_case'](
            case, command, digest, system, cpus, check_disk=check_disk, entry=NATIVE.entry,
            probe=SERVICE['PROBE'].replace('aarch64', NATIVE.machine), uuid=IMAGES['PROFILES'][profile].uuid)
    else:
        if previous:
            requests = HANDOFF['drive'](platform=NATIVE)
        elif profile == 'console':
            requests = console_drive()
        else:
            requests = CHECK['drive'](True, platform=NATIVE)
        # This copies and hashes both a pristine disk and a previous boot's disk
        # before launch. Linux and Keruba never open the same file for writing.
        if not review:
            HANDOFF['boot_case'](case, source, digest, command, timeout, requests)
        result = CHECK['inspect_case'](
            case, command, digest, system, cpus, True, requests, platform=NATIVE,
            check_disk=check_disk, validate=check_console if profile == 'console' else None)
        if previous:
            result.update(HANDOFF['check_handoff']((case / 'serial.bin').read_bytes(), system, platform=NATIVE))
    if system == 'keruba':
        boot = CHECK['serial_lines']((case / 'serial.bin').read_bytes())
        require(sum(line.startswith('Keruba x86_64 / PVH 0x') for line in boot) == 1,
                f'expected one native PVH boot in {case.name}')
        if memory > 512 or any(line.startswith('Keruba RAM ') for line in boot):
            check_ram(boot, memory)
    require(not source.samefile(disk) and result['after'] != digest, f'no separate updated disk in {case.name}')
    return result


def inspect_run(out, *, review, timeout=300):
    machine = json.loads((out / 'machine.json').read_text())
    cpus_list = machine['cpus']
    profile = machine['profile']
    require(machine['schema'] == SCHEMA and machine['accel'] == 'kvm' and profile in PROFILES,
            'unexpected machine description')
    require(cpus_list in ([1], [4], [1, 4]), 'unexpected CPU plan')
    require(sha(Path(machine['qemu'])) == machine['qemu_sha256'], 'QEMU executable changed')
    pristine = out / 'pristine.img'
    before = IMAGES['PROFILES'][profile].disk_sha256
    require(sha(pristine) == before, 'wrong pristine disk')
    kernels = {key: sha(out / name) for key, name in BASE['KERNELS'].items()}
    require(kernels['linux'] == BASE['LINUX_SHA'], 'wrong distro reference')
    boots, exchanges = [], []
    for count in cpus_list:
        for system in SYSTEMS:
            boots.append(exercise(out, machine, count, system, pristine, before, timeout, review=review))
    if profile == 'cloud':
        for boot in boots:
            previous = boot['system']
            system = 'linux' if previous == 'keruba' else 'keruba'
            source = out / boot['case'] / 'root.img'
            exchange = exercise(out, machine, boot['cpus'], system, source, boot['after'], timeout,
                                review=review, previous=previous)
            require(sha(source) == boot['after'], 'input disk changed during handoff')
            exchanges.append(exchange)
    require(sha(pristine) == before, 'pristine disk changed during test')
    result = {'machine': machine, 'partial': cpus_list != list(COUNTS), 'kernels': kernels,
              'disk_sha256': before, 'boots': boots, 'handoffs': exchanges}
    report = out / 'result.json'
    if review:
        require(json.loads(report.read_text()) == result, 'changed evidence on review')
    else:
        write_json(report, result)
    return result


def retained(directory, *, exchanges):
    out = Path(directory).expanduser().resolve(strict=True)
    result = inspect_run(out, review=True)
    require(result['machine']['profile'] == 'cloud' and not result['partial'],
            'journal verification requires both CPU counts and both kernels on Ubuntu Server')
    inputs = []
    for boot in result['handoffs' if exchanges else 'boots']:
        name = boot['case']
        item = (name, out / name / 'root.img', boot['after'])
        if exchanges:
            identity = CONSOLE['identity'](boot['system'], machine=NATIVE.machine).rsplit(' ', 1)[0]
            item += (boot['previous_boot'], boot['current_boot'], identity.encode())
        inputs.append(item)
    return out, inputs


def retained_journal_inputs(directory):
    return retained(directory, exchanges=False)


def retained_handoff_inputs(directory):
    return retained(directory, exchanges=True)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new test directory, or existing evidence with --review')
    cli.add_argument('--profile', choices=PROFILES, default='cloud')
    cli.add_argument('--disk', type=Path, help='pristine raw Ubuntu disk')
    cli.add_argument('--kernel', type=Path, help='Keruba network PVH image')
    cli.add_argument('--linux-image', type=Path, default=BASE['LINUX'])
    cli.add_argument('--qemu', default=BOOT['X86']['DEFAULT_QEMU'])
    cli.add_argument('--timeout', type=int, default=300, help='seconds per boot')
    cli.add_argument('--cpus', type=int, choices=COUNTS, help='partial run at this CPU count')
    cli.add_argument('--review', action='store_true', help='recheck the recorded profile without booting')
    cli.add_argument('--ram-mib', type=int, help='guest memory for a new run (default: 512 MiB)')
    args = cli.parse_args(argv)
    if args.ram_mib is not None and (args.ram_mib < 512 or args.review):
        cli.error('--ram-mib requires a new run with at least 512 MiB')
    if args.ram_mib and args.ram_mib > 512 and not args.kernel:
        cli.error('choose a dynamic disk kernel for a larger guest')
    if not 1 <= args.timeout <= 3600:
        cli.error('--timeout must be 1..3600')
    out = args.out.expanduser().resolve()
    try:
        if not args.review:
            preflight(args, out)
        result = inspect_run(out, review=args.review, timeout=args.timeout)
    except (KeyError, ValueError, OSError, RuntimeError, subprocess.SubprocessError, SMOKE['SmokeError']) as error:
        cli.exit(1, f'Ubuntu x86-64 check failed: {error}\n')
    count = len(result['boots']) + len(result['handoffs'])
    label = ' (partial run)' if result['partial'] else ''
    print(f'PASS {count} x86-64 {result["machine"]["profile"]} boots and filesystem checks{label} ({out})')


if __name__ == '__main__':
    sys.exit(main())
