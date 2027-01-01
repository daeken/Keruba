#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot and review the complete Ubuntu Server console on Arm64."""
import argparse
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import tarfile

HERE = Path(__file__).resolve().parent
SERVER = runpy.run_path(str(HERE / 'server_check.py'))
CONSOLE, REF, SMOKE = (SERVER[name] for name in ('CONSOLE', 'REF', 'SMOKE'))
COUNTS, SYSTEMS = SERVER['COUNTS'], SERVER['SYSTEMS']
one_line, require, serial_lines, write_json = (SERVER[name] for name in ('one_line', 'require', 'serial_lines', 'write_json'))
CLOUD = runpy.run_path(str(HERE / 'cloud.py'))
SYSTEMD_CONSOLE = runpy.run_path(str(HERE / 'systemd_console.py'))

SYSTEMD_VERSION = SERVER['SYSTEMD_VERSION']
PYTHON_VERSION = '3.14.3-0ubuntu2'
PROBE_PREFIX = 'CLOUD-CHECK '
INSTALLED_PACKAGES = 614
SCHEMA = 'keruba-ubuntu-cloud/2'
BASELINE_SCHEMA = 'keruba-ubuntu-cloud/1'
JOURNAL_MESSAGE = b'Keruba Ubuntu Server journal check'
START = (
    b"printf '\\nCLOUD-CHECK BEGIN\\n'; [[ $- == *i* && $- == *m* && -t 0 && -t 1 && -t 2 && $EUID == 0 ]]"
    b" && echo 'CLOUD-CHECK shell=interactive-tty-root'",
    b". /etc/os-release && [[ $ID == ubuntu ]] && printf 'CLOUD-CHECK release=%s\\n' \"$PRETTY_NAME\"",
)
PID = b"IFS= read -r pid1 </proc/1/comm && printf 'CLOUD-CHECK pid1=%s\\n' \"$pid1\""
COMMANDS = (
    b"systemctl --quiet is-active systemd-journald.service && echo 'CLOUD-CHECK journal=active'",
    b"[[ $(systemctl show -p LoadState --value ssh.socket) == masked ]] && ! systemctl --quiet is-active ssh.socket ssh.service"
    b" && echo 'CLOUD-CHECK ssh=masked-inactive'",
    b"IFS= read -r cmdline </proc/cmdline && [[ \" $cmdline \" == *\" cloud-init=disabled \"* ]]"
    b" && echo 'CLOUD-CHECK cloud-init=disabled'",
    b"printf 'CLOUD-CHECK packages=%s\\n' \"$(dpkg-query -W -f='${db:Status-Status}\\n' | grep -cx installed)\"",
    b"for package in python3 systemd; do dpkg-query -W -f='CLOUD-CHECK package=${binary:Package} ${db:Status-Status} ${Version}\\n' \"$package\"; done",
    b"sleep 1 & fg %1 && echo 'CLOUD-CHECK job-control=ok'",
)
PYTHON = b"/usr/bin/python3 -I -S -c 'print(\"CLOUD-CHECK python=\" + str(6 * 7))'"
# Keep the original input sequence available for review of early boots.
IDENTITY = (b"uname=$(/usr/bin/uname -srm); [[ $uname = \"$(</proc/sys/kernel/ostype) "
            b"$(</proc/sys/kernel/osrelease) aarch64\" && $(uname -v) = \"$(</proc/sys/kernel/version)\""
            b" && $(</proc/version) = \"Linux version $(</proc/sys/kernel/osrelease) \"* ]]"
            b" && printf 'CLOUD-CHECK uname=%s\\n' \"$uname\"")
SYSTEM = (
    b"systemctl is-system-running --wait | grep -qx running && echo 'CLOUD-CHECK system=running'",
    b"printf '%s\\n' '" + JOURNAL_MESSAGE + b"' | systemd-cat -t keruba-check"
    b" && journalctl --sync && echo 'CLOUD-CHECK journal=synced'",
    b"libs=$(/sbin/ldconfig -p) && [[ $libs = *'libicudata.so.78 '* && $libs = *'libpython3.14.so.1.0 '* ]]"
    b" && echo 'CLOUD-CHECK linker-cache=icu,python'",
)
RUNTIME = (b"/usr/bin/python3 -I -S -c 'import os,select,sys; os.dup2(1,255); "
           b"print(\"CLOUD-CHECK runtime=\" + sys.version.split()[0], os.uname().sysname, "
           b"os.uname().release, select.select([],[255],[],0)[1])'")
LARGE_MAP = (b"/usr/bin/python3 -I -S -c 'import mmap,os; "
             b"f=open(\"/usr/lib/aarch64-linux-gnu/libicudata.so.78\",\"rb\"); "
             b"m=mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ); "
             b"print(\"CLOUD-CHECK shared=\"+str(len(m)), m[:4].hex(), "
             b"m[-4096:]==os.pread(f.fileno(),4096,len(m)-4096))'")
WARNINGS = re.compile(r'\b(?:failed|warning|warn|ignored|ignoring|not supported|not implemented|timed out)\b', re.I)
FATAL = ('Kernel panic', 'panicked at', 'Oops:', ' BUG: ', 'EXT4-fs error', 'Keruba disk shutdown errno', 'Keruba block timeout')


@dataclass(frozen=True)
class Platform:
    machine: str
    package_arch: str
    entry: str
    packages: int
    icu_bytes: int


ARM = Platform('aarch64', 'arm64', 'EL0', INSTALLED_PACKAGES, 33163072)


def drive(python=False, *, legacy=False, platform=ARM):
    if legacy:
        commands = (*START, PID + b"; printf 'CLOUD-CHECK uname='; uname -sm", *COMMANDS)
    else:
        commands = (*START, PID, IDENTITY, *COMMANDS, *SYSTEM)
    if python:
        commands += (PYTHON,) if legacy else (PYTHON, RUNTIME, LARGE_MAP)
    commands += (b"echo 'CLOUD-CHECK END'", b'exit 0')
    machine = platform.machine.encode()
    return [(CONSOLE['PROMPT'], entry.replace(b'aarch64', machine) + b'\n') for entry in commands]


def check_transport(lines, system, cpus, *, platform=ARM):
    require(not any(token in line for line in lines for token in FATAL), 'unexpected kernel diagnostic')
    startup = one_line(lines, rf'systemd {re.escape(SYSTEMD_VERSION)} running in system mode \(.+\)',
                       'missing or duplicated pinned systemd startup banner')
    journal = one_line(lines, r'\[\s*OK\s*\] Started systemd-journald\.service - Journal Service\.',
                       'missing or duplicated journal service start')
    console = one_line(lines, r'\[\s*OK\s*\] Started keruba-console\.service - .+\.',
                       'missing or duplicated console service start')
    stopped = one_line(lines, r'keruba-console\.service: Deactivated successfully\.',
                       'console did not exit successfully')
    target = one_line(lines, r'\[\s*OK\s*\] Reached target poweroff\.target - System Power Off\.',
                      'missing or duplicated systemd poweroff target')
    powered = one_line(lines, r'(?:systemd-shutdown\[1\]: )?Powering off\.',
                       'missing or duplicated systemd shutdown')
    require(startup < journal < console < stopped < target < powered, 'out-of-order systemd observations')
    require(not any(re.search(r'(?:systemd-journald|keruba-console)\.service: Failed', line)
                    or (re.search(r'(?:systemd-journald|keruba-console)\.service: Main process exited', line)
                        and 'status=0/SUCCESS' not in line)
                    or re.match(r'\[\s*FAILED\s*\].*(?:systemd-journald|keruba-console|Journal Service)', line)
                    for line in lines), 'journal or console service reported a failure')
    fs_shutdown = lines[target + 1:powered]
    require(any(line.startswith("Remounting '/' read-only") for line in fs_shutdown)
            and 'All filesystems unmounted.' in fs_shutdown
            and any(re.fullmatch(r'(?:systemd-shutdown\[1\]: )?Syncing filesystems and block devices\.', line)
                    for line in fs_shutdown), 'incomplete root filesystem shutdown')

    boot, shutdown = lines[:startup], lines[powered + 1:]
    require(bool(shutdown), 'guest stopped before kernel power off')
    if system == 'linux':
        count = f'smp: Brought up 1 node, {cpus} CPU' + ('s' if cpus > 1 else '')
        require([line for line in boot if line.startswith('smp: Brought up ')] == [count],
                'Linux CPU count differs from the requested count')
        require(any(line.startswith(f'Linux version {REF.LINUX_VERSION} ') for line in boot)
                and 'Run /sbin/init as init process' in boot and shutdown[-1] == 'reboot: Power down',
                'incomplete pinned Linux boot or shutdown')
    else:
        require(any(line.startswith(f'Keruba {platform.entry} /sbin/init entry=') for line in boot)
                and shutdown[-1] == 'Keruba power down', 'incomplete Keruba boot or shutdown')
        online = [line for line in boot if line.startswith('Keruba SMP online=')]
        require(online == ([f'Keruba SMP online={cpus}'] if cpus > 1 else []),
                'Keruba CPU count differs from the requested count')
        if cpus > 1:
            require(SMOKE['guest_workers_parked'](shutdown, cpus), 'incomplete Keruba SMP shutdown')
    return console, stopped


def expected_observations(system, python=False, *, legacy=False, platform=ARM):
    uname = CONSOLE['identity'](system, legacy=legacy, machine=platform.machine)
    fields = [
        'BEGIN', 'shell=interactive-tty-root', 'release=Ubuntu 26.04.1 LTS', 'pid1=systemd',
        f'uname={uname}', 'journal=active', 'ssh=masked-inactive', 'cloud-init=disabled',
        f'packages={platform.packages}', f'package=python3 installed {PYTHON_VERSION}',
        f'package=systemd installed {SYSTEMD_VERSION}', 'job-control=ok',
    ]
    if not legacy:
        fields.extend(('system=running', 'journal=synced', 'linker-cache=icu,python'))
    if python:
        fields.append('python=42')
        if not legacy:
            fields.extend((f'runtime=3.14.4 {uname.removesuffix(" " + platform.machine)} [255]',
                           f'shared={platform.icu_bytes} 7f454c46 True'))
    fields.append('END')
    return fields


def check_serial(raw, system, cpus, python=False, *, legacy=False, platform=ARM):
    lines = serial_lines(raw)
    console, stopped = check_transport(lines, system, cpus, platform=platform)
    fields = expected_observations(system, python, legacy=legacy, platform=platform)
    observed = [line.removeprefix(PROBE_PREFIX) for line in lines if line.startswith(PROBE_PREFIX)]
    require(observed == fields, f'wrong full Server observations: {observed!r}')
    require(console < lines.index(PROBE_PREFIX + 'BEGIN') < lines.index(PROBE_PREFIX + 'END') < stopped,
            'console observations outside the active service')
    return {'observations': observed, 'warnings': [line for line in lines if WARNINGS.search(line)]}


def prepare(args, out):
    qemu = CONSOLE['qemu_binary'](args.qemu)
    linux = CONSOLE['linux_image'](args.linux_image)
    keruba = None if args.linux_only else CONSOLE['keruba_image'](args.kernel, server_root=True)
    out.mkdir(mode=0o700, parents=True)
    CLOUD['prepare_disk'](out / 'pristine.img', args.disk)
    shutil.copyfile(linux, out / 'linux.Image')
    if keruba is not None:
        shutil.copyfile(keruba, out / 'keruba.Image')
    write_json(out / 'machine.json', {'schema': SCHEMA, 'qemu': qemu, 'qemu_sha256': CLOUD['sha'](Path(qemu)),
                                     'cpus': [args.cpus] if args.cpus else list(COUNTS),
                                     'systems': ['linux'] if args.linux_only else list(SYSTEMS),
                                     'python': args.python})


def boot_case(case, pristine, command, timeout, requests):
    case.mkdir(mode=0o700)
    before = CLOUD['prepare_disk'](case / 'root.img', pristine)
    launch_case(case, command, timeout, requests, before)


def sync_copy(disk):
    # A hash check can read the host's cache. Complete the private copy
    # before the guest's first flush has to wait for it too.
    with disk.open('r+b') as stream:
        os.fsync(stream.fileno())


def launch_case(case, command, timeout, requests, before, *, sync=True, before_send=None):
    if sync:
        sync_copy(case / 'root.img')
    write_json(case / 'launch.json', {'argv': command, 'before': before})
    (case / 'stdin.bin').write_bytes(b''.join(data for _, data in requests))
    try:
        hooks = {} if before_send is None else {'before_send': before_send}
        _, _, status = SMOKE['boot'](command, timeout, case, drive=requests, **hooks)
    except SMOKE['SmokeError'] as error:
        raise ValueError(f'{case / "serial.bin"}: {error}') from error
    write_json(case / 'status.json', status)


def inspect_case(case, command, before, system, cpus, python, requests, *, legacy=False,
                 platform=ARM, check_disk=None, validate=None):
    require(json.loads((case / 'launch.json').read_text()) == {'argv': command, 'before': before},
            f'wrong QEMU command or initial disk in {case}')
    require((case / 'stdin.bin').read_bytes() == b''.join(data for _, data in requests),
            f'wrong serial input in {case}')
    require((case / 'status.json').read_bytes() == b'0\n' and not (case / 'qemu-stderr.bin').read_bytes(),
            f'QEMU failed in {case}')
    serial = case / 'serial.bin'
    try:
        raw = serial.read_bytes()
        observed = (validate(raw, system, cpus) if validate is not None
                    else check_serial(raw, system, cpus, python, legacy=legacy, platform=platform))
    except ValueError as error:
        raise ValueError(f'{serial}: {error}') from error
    disk = case / 'root.img'
    report = (check_disk or CLOUD['check'])(disk)
    return {'case': case.name, 'system': system, 'cpus': cpus, 'before': before, 'after': CLOUD['sha'](disk),
            'e2fsck': report.splitlines()[-1], 'serial_sha256': CLOUD['sha'](serial), **observed}


def run(args):
    out = args.out.expanduser().resolve()
    if not args.review:
        prepare(args, out)
    machine = json.loads((out / 'machine.json').read_text())
    qemu, systems, cpus_list, python = (machine[name] for name in ('qemu', 'systems', 'cpus', 'python'))
    require(systems in (['linux'], list(SYSTEMS)) and cpus_list in ([1], [4], list(COUNTS))
            and type(python) is bool, 'unexpected full Server boot plan')
    require(not args.linux_only or systems == ['linux'], '--linux-only does not match the recorded boot plan')
    require(args.cpus is None or cpus_list == [args.cpus], '--cpus does not match the recorded boot plan')
    require(not args.python or python, '--python does not match the recorded boot plan')
    require(CLOUD['sha'](Path(qemu)) == machine['qemu_sha256'], 'QEMU executable digest changed')
    pristine = out / 'pristine.img'
    before = CLOUD['sha'](pristine)
    require(before == CLOUD['DISK_SHA'], 'unexpected pristine Ubuntu cloud root SHA-256')
    kernels = {system: CLOUD['sha'](out / f'{system}.Image') for system in systems}
    require(kernels['linux'] == REF.LINUX_IMAGE_SHA, 'unexpected Linux Image SHA-256')

    schema = machine.get('schema', BASELINE_SCHEMA)
    legacy = args.review and schema == BASELINE_SCHEMA
    require(legacy or schema == SCHEMA, 'unexpected cloud evidence schema')
    requests = drive(python, legacy=legacy)
    boots = []
    for system in systems:
        for cpus in cpus_list:
            case = out / f'{cpus}cpu-{system}'
            command = SYSTEMD_CONSOLE['command'](qemu, out / f'{system}.Image', case / 'root.img', cpus, cloud=True, legacy=legacy)
            print(f'Checking full Ubuntu Server on {case.name}', flush=True)
            if not args.review:
                boot_case(case, pristine, command, args.timeout, requests)
            boots.append(inspect_case(case, command, before, system, cpus, python, requests, legacy=legacy))

    partial = systems != list(SYSTEMS) or cpus_list != list(COUNTS)
    results = {'schema': schema, 'partial': partial, 'systems': systems, 'cpus': cpus_list,
               'disk_sha256': before, 'kernels': kernels, 'qemu_sha256': machine['qemu_sha256'],
               'python': python, 'boots': boots}
    report = out / 'result.json'
    if args.review:
        require(results == json.loads(report.read_text()), 'record changed on independent review')
    else:
        write_json(report, results)
    scope = ' (partial run)' if partial else ''
    print(f'PASS {len(boots)} full Ubuntu Server boots and filesystem checks{scope} ({report})')


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new output directory, or retained directory for --review')
    cli.add_argument('--review', action='store_true', help='validate retained boots and rerun read-only e2fsck')
    cli.add_argument('--disk', type=Path, help='pristine full Ubuntu Server disk (default: build offline)')
    images = cli.add_mutually_exclusive_group()
    images.add_argument('--kernel', type=Path, help='prebuilt network-enabled Keruba Image with --server-root')
    images.add_argument('--linux-only', action='store_true', help='collect a partial run on pinned Linux')
    cli.add_argument('--cpus', type=int, choices=COUNTS, help='CPU count (default: run both counts)')
    cli.add_argument('--python', action='store_true', help='also exercise native Python, select and a large shared file mapping')
    cli.add_argument('--linux-image', type=Path, default=CONSOLE['LINUX'])
    cli.add_argument('--qemu', default='qemu-system-aarch64')
    cli.add_argument('--timeout', type=int, default=1800, help='seconds per boot (default: 1800)')
    args = cli.parse_args(argv)
    if args.timeout < 1:
        cli.error('choose a positive per-boot timeout')
    try:
        run(args)
    except (SMOKE['SmokeError'], OSError, RuntimeError, ValueError, TypeError, KeyError,
            subprocess.SubprocessError, tarfile.TarError) as error:
        cli.exit(1, f'Full Ubuntu Server check failed: {error}\n')


if __name__ == '__main__':
    main()
