#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot and review the stock Ubuntu Server systemd probe on Arm64."""
import argparse
import json
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import tarfile

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
SERVER = runpy.run_path(str(HERE / 'server.py'))
CONSOLE, REF, SMOKE = (CHECK[name] for name in ('CONSOLE', 'REF', 'SMOKE'))
require, sha, write_json = (CHECK[name] for name in ('require', 'sha', 'write_json'))
SYSTEMS = ('linux', 'keruba')
COUNTS = (1, 4)
SYSTEMD_VERSION = '259.9-0ubuntu0.1'
PROBE = 'KERUBA-UBUNTU-SERVER: Ubuntu 26.04.1 LTS | PID 1: systemd | aarch64 | glibc 2.43'
PROBE_UNIT = 'keruba-ubuntu-probe.service'
TERMINAL = re.compile(r'\x1b(?:M|\[[0-?]*[ -/]*[@-~]|[P\]][^\r\n]*?(?:\x1b\\|\x07))')
TIMESTAMP = re.compile(r'^\[\s*\d+\.\d+\]\s*')


def serial_lines(raw):
    text = TERMINAL.sub('', raw.decode(errors='replace')).replace('\r', '')
    return [TIMESTAMP.sub('', line.strip()) for line in text.splitlines() if line.strip()]


def one_line(lines, pattern, message):
    matches = [index for index, line in enumerate(lines) if re.fullmatch(pattern, line)]
    require(len(matches) == 1, message)
    return matches[0]


def check_serial(raw, system, cpus, *, probe=PROBE, entry='EL0', uuid=SERVER['UUID']):
    lines = serial_lines(raw)
    diagnostics = ('Kernel panic', 'panicked at', 'Oops:', ' BUG: ', 'EXT4-fs error',
                   'Keruba disk shutdown errno', 'Keruba block timeout', 'Failed to start Journal Service')
    require(not any(message in line for line in lines for message in diagnostics),
            'unexpected kernel or journal diagnostic')
    startup = one_line(lines, rf'systemd {re.escape(SYSTEMD_VERSION)} running in system mode \(.+\)',
                       'missing or duplicated stock systemd startup banner')
    journal = one_line(lines, r'\[\s*OK\s*\] Started systemd-journald\.service - Journal Service\.',
                       'missing or duplicated journal service start')
    probe = one_line(lines, rf'(?:keruba-ubuntu-probe\[\d+\]: )?{re.escape(probe)}',
                     'missing or duplicated exact Ubuntu Server probe')
    require(sum('KERUBA-UBUNTU-SERVER:' in line for line in lines) == 1,
            'ambiguous Ubuntu Server probe output')
    finished = one_line(lines, r'\[\s*OK\s*\] Finished keruba-ubuntu-probe(?:\.service\b|[.\w]*…).+\.',
                        'missing or duplicated successful probe service completion')
    failures = [line for line in lines if line.startswith(f'{PROBE_UNIT}: Failed')
                or (line.startswith(f'{PROBE_UNIT}: Main process exited,') and 'status=0/SUCCESS' not in line)
                or re.match(r'\[\s*FAILED\s*\].*keruba-ubuntu-probe\b', line)]
    require(not failures, 'probe service reported a failure')
    target = one_line(lines, r'\[\s*OK\s*\] Reached target poweroff\.target - System Power Off\.',
                      'missing or duplicated systemd poweroff target')
    powering_off = one_line(lines, r'(?:systemd-shutdown\[1\]: )?Powering off\.',
                            'missing or duplicated systemd shutdown')
    require(startup < journal < probe < finished < target < powering_off, 'out-of-order systemd observations')
    require(any(re.fullmatch(r'(?:systemd-shutdown\[1\]: )?Syncing filesystems and block devices\.', line)
                for line in lines[target + 1:powering_off]), 'systemd shutdown did not sync filesystems')

    boot, shutdown = lines[:startup], lines[powering_off + 1:]
    require(bool(shutdown), 'guest stopped before kernel power off')
    if system == 'linux':
        count = f'smp: Brought up 1 node, {cpus} CPU' + ('s' if cpus > 1 else '')
        require(any(line.startswith(f'Linux version {REF.LINUX_VERSION} ') for line in boot)
                and 'Run /sbin/init as init process' in boot, 'incomplete pinned Linux boot')
        require(count in boot, 'Linux CPU count differs from the requested count')
        require(f'EXT4-fs (vda): re-mounted {uuid} ro.' in lines[target + 1:powering_off]
                and shutdown[-1] == 'reboot: Power down', 'incomplete Linux root shutdown')
    else:
        require(any(line.startswith(f'Keruba {entry} /sbin/init entry=') for line in boot)
                and shutdown[-1] == 'Keruba power down', 'incomplete Keruba boot or shutdown')
        require(any(line.startswith("Remounting '/' read-only") for line in lines[target + 1:powering_off])
                and 'All filesystems unmounted.' in lines[target + 1:powering_off],
                'incomplete Keruba root shutdown')
        online = [line for line in boot if line.startswith('Keruba SMP online=')]
        require(online == ([f'Keruba SMP online={cpus}'] if cpus > 1 else []),
                'Keruba CPU count differs from the requested count')
        if cpus > 1:
            require(SMOKE['guest_workers_parked'](shutdown, cpus), 'incomplete Keruba SMP shutdown')


def prepare(args, out):
    qemu = CONSOLE['qemu_binary'](args.qemu)
    linux = CONSOLE['linux_image'](args.linux_image)
    keruba = None if args.linux_only else CONSOLE['keruba_image'](args.kernel)
    out.mkdir(mode=0o700, parents=True)
    SERVER['prepare_disk'](out / 'pristine.img', args.disk)
    shutil.copyfile(linux, out / 'linux.Image')
    if keruba is not None:
        shutil.copyfile(keruba, out / 'keruba.Image')
    write_json(out / 'machine.json', {'qemu': qemu, 'qemu_sha256': sha(Path(qemu)), 'cpus': list(COUNTS),
                                     'systems': ['linux'] if args.linux_only else list(SYSTEMS)})


def boot_case(case, pristine, command, timeout):
    case.mkdir()
    disk = case / 'root.img'
    shutil.copyfile(pristine, disk)
    write_json(case / 'launch.json', {'argv': command, 'before': sha(disk)})
    try:
        _, _, status = SMOKE['boot'](command, timeout, case)
    except SMOKE['SmokeError'] as error:
        raise ValueError(f'{case / "serial.bin"}: {error}') from error
    write_json(case / 'status.json', status)


def inspect_case(case, command, before, system, cpus, *, check_disk=None, **expected):
    require(json.loads((case / 'launch.json').read_text()) == {'argv': command, 'before': before},
            f'wrong QEMU command or pristine disk in {case}')
    require((case / 'status.json').read_bytes() == b'0\n' and not (case / 'qemu-stderr.bin').read_bytes(),
            f'QEMU failed in {case}')
    serial = case / 'serial.bin'
    try:
        check_serial(serial.read_bytes(), system, cpus, **expected)
    except ValueError as error:
        raise ValueError(f'{serial}: {error}') from error
    disk = case / 'root.img'
    report = (check_disk or SERVER['EXT4']['check'])(disk)
    return {'case': case.name, 'system': system, 'cpus': cpus, 'before': before, 'after': sha(disk),
            'e2fsck': report.splitlines()[-1], 'serial_sha256': sha(serial)}


def run(args):
    out = args.out.expanduser().resolve()
    if not args.review:
        prepare(args, out)
    machine = json.loads((out / 'machine.json').read_text())
    systems = machine['systems']
    require(systems in (['linux'], list(SYSTEMS)) and machine['cpus'] == list(COUNTS),
            'unexpected Ubuntu Server boot plan')
    require(not args.linux_only or systems == ['linux'], '--linux-only does not match the recorded boot plan')
    qemu = machine['qemu']
    require(sha(Path(qemu)) == machine['qemu_sha256'], 'QEMU executable digest changed')
    pristine = out / 'pristine.img'
    before = sha(pristine)
    require(before == SERVER['DISK_SHA'], 'unexpected pristine Ubuntu Server disk SHA-256')
    kernels = {system: sha(out / f'{system}.Image') for system in systems}
    require(kernels['linux'] == REF.LINUX_IMAGE_SHA, 'unexpected Linux Image SHA-256')

    boots = []
    for system in systems:
        for cpus in COUNTS:
            case = out / f'{cpus}cpu-{system}'
            command = SERVER['command'](CONSOLE, qemu, out / f'{system}.Image', case / 'root.img', cpus)
            print(f'Checking Ubuntu Server on {case.name}', flush=True)
            if not args.review:
                boot_case(case, pristine, command, args.timeout)
            boots.append(inspect_case(case, command, before, system, cpus))

    partial = systems == ['linux']
    results = {'schema': 'keruba-ubuntu-server/1', 'partial': partial, 'base_sha256': before,
               'kernels': kernels, 'systemd_version': SYSTEMD_VERSION, 'probe': PROBE,
               'qemu_sha256': machine['qemu_sha256'], 'cpus': list(COUNTS), 'boots': boots}
    report = out / 'result.json'
    if args.review:
        require(results == json.loads(report.read_text()), 'record changed on independent review')
    else:
        write_json(report, results)
    scope = ' (Linux-only partial run)' if partial else ''
    print(f'PASS {len(boots)} Ubuntu Server boots and filesystem checks{scope} ({report})')


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new output directory, or retained directory for --review')
    cli.add_argument('--review', action='store_true', help='validate retained boots and rerun e2fsck')
    cli.add_argument('--disk', type=Path, help='pristine Ubuntu Server disk to copy (default: build offline)')
    images = cli.add_mutually_exclusive_group()
    images.add_argument('--kernel', type=Path, help='prebuilt network-enabled large-root Keruba Image')
    images.add_argument('--linux-only', action='store_true', help='collect a partial run on the pinned Linux image')
    cli.add_argument('--linux-image', type=Path, default=CONSOLE['LINUX'])
    cli.add_argument('--qemu', default='qemu-system-aarch64')
    cli.add_argument('--timeout', type=int, default=240, help='seconds per boot')
    args = cli.parse_args(argv)
    if not 1 <= args.timeout <= 900:
        cli.error('choose a boot timeout between 1 and 900 seconds')
    try:
        run(args)
    except (SMOKE['SmokeError'], OSError, RuntimeError, ValueError, TypeError, KeyError,
            subprocess.SubprocessError, tarfile.TarError) as error:
        cli.exit(1, f'Ubuntu Server check failed: {error}\n')


if __name__ == '__main__':
    main()
