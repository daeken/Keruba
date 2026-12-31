#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Pass an Alpine ext4 root between AArch64 Keruba and Linux, then review it."""
import argparse
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
DISK = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
SMOKE = runpy.run_path(str(ROOT / 'scripts/linux_smoke.py'))
disk_shutdown_error = runpy.run_path(str(HERE.parent / 'disk_shutdown.py'))['disk_shutdown_error']
BASE = runpy.run_path(str(HERE / 'base.py'))
EXT4 = BASE['MINI']['EXT4']
REF = DISK['REF']
ROOT_SHA = '2513f791d9b100d4c776a912165c7a1165d5e197206d05841c3fb2969fdf6516'
LINUX = Path.home() / 'keruba-oracle' / REF.LINUX_VERSION / 'out/Image'
SCHEMA = 'keruba-alpine/2'
BASELINE_SCHEMA = 'keruba-alpine/1'
STEPS = (('keruba', 'install'), ('keruba', 'verify'), ('linux', 'remove'),
         ('linux', 'install'), ('keruba', 'remove'), ('linux', 'clean'))
PACKAGES = """alpine-base alpine-baselayout alpine-baselayout-data alpine-conf alpine-keys
alpine-release apk-tools busybox busybox-binsh busybox-ifupdown busybox-mdev-openrc
busybox-openrc busybox-suid ca-certificates-bundle libapk libcap2 libcrypto3 libssl3
mdev-conf musl musl-utils openrc openrc-user scanelf ssl_client zlib""".split()
BASE_FILES = [
    'a70dccbb50dbc9d4a849b2f12e9c9f45d8e4d9d162a70ae6fa61f5c046ae51e8  /bin/busybox',
    'e1104e8cdecad9b693d56bdac481d62348a0857670d188f3d13d9c3e9400a6e7  /sbin/apk',
    '4723e4caefd84b40d4164d62762360d3e7ab0b968eae16ea4aa6781e6d59141e  /lib/ld-musl-aarch64.so.1',
    '06b7d8942200b3baaba1bbd5a35a35d21abbfa160eddb1fd3a561cc43aeff0e5  /sbin/openrc',
]
EXTRA_FILES = [
    '5304eeafcbfade58c77332be2759081c292c0a730e64e4f2cd6b655ed85b9027  /usr/bin/jq',
    'd94edb824d8e384e738ed1de019a9a466787ab7947fba07e633cbac2a03f616a  /usr/lib/libjq.so.1',
    'bc3cacf4edf5ff7b05c02fe37e912e89be0f62b9e3a386d98bf717371e28d01f  /usr/lib/libonig.so.5',
]
LOADER = '/lib/ld-musl-aarch64.so.1'
LIBC = f'libc.musl-aarch64.so.1 => {LOADER}'
APK_LIBS = [LOADER, 'libapk.so.3.0.0 => /usr/lib/libapk.so.3.0.0',
            'libz.so.1 => /usr/lib/libz.so.1', LIBC,
            'libssl.so.3 => /usr/lib/libssl.so.3', 'libcrypto.so.3 => /usr/lib/libcrypto.so.3']
JQ_LIBS = [LOADER, 'libjq.so.1 => /usr/lib/libjq.so.1', 'libonig.so.5 => /usr/lib/libonig.so.5', LIBC]


@dataclass(frozen=True)
class Observations:
    arch: str
    base_files: list[str]
    extra_files: list[str]
    base_size: str
    installed_size: str


ARM = Observations('aarch64', BASE_FILES, EXTRA_FILES, '13.3 MiB', '14.4 MiB')


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(path):
    with path.open('rb') as src:
        digest = hashlib.sha256()
        for chunk in iter(lambda: src.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def plan(cpus):
    for index, (system, action) in enumerate(STEPS, 1):
        yield f'{cpus}cpu-{index:02}-{system}-{action}', system, action


def session(arch):
    return (HERE / 'session.sh').read_bytes().replace(b'ld-musl-aarch64', f'ld-musl-{arch}'.encode())


def drive(ticket, action, *, arch='aarch64'):
    script = session(arch)
    start = f"sh -eu -s -- {action} {ticket} <<'KRBDONE'\n".encode()
    end = b"KRBDONE\nprintf '\\nSTATUS-%s\\n' \"$?\"\n"
    request = start + script + end
    require(len(request) < 4096, 'test script exceeds the serial buffer')
    return [(b'alpine:~# ', request), (b'\r\nSTATUS-', b'exit\n')]


def system_name(system, *, baseline=False):
    if system == 'keruba':
        return 'Keruba 0.1.0' if baseline else 'Linux 6.12.121-keruba'
    return 'Linux ' + REF.LINUX_VERSION


def expected(cpus, system, action, history, *, baseline=False, guest=ARM):
    bare = ' '.join(PACKAGES)
    full = ' '.join(sorted(PACKAGES + list(BASE['EXTRAS'])))
    apk_libs = [line.replace('aarch64', guest.arch) for line in APK_LIBS]
    jq_libs = [line.replace('aarch64', guest.arch) for line in JQ_LIBS]
    lines = [f'{system_name(system, baseline=baseline)} {guest.arch}', 'alpine', str(cpus), '3.25.1', '/bin/busybox',
             'ef53', '1021994', 'default', ' * status: started', ' * status: started',
             'locks-ok', f'apk-tools 3.0.12-r0, compiled for {guest.arch}.', *guest.base_files, *apk_libs,
             bare if action in ('install', 'clean') else full]
    if action == 'install':
        lines += ['(1/4) Installing ed (1.22.6-r0)', '(2/4) Installing oniguruma (6.9.10-r0)',
                  '(3/4) Installing jq (1.8.2-r0)', '(4/4) Installing tree (2.3.2-r0)',
                  'Executing busybox-1.38.0-r13.trigger', f'OK: {guest.installed_size} in 30 packages']
    if action != 'clean':
        lines += [*guest.extra_files, *jq_libs, '10', 'tree v2.3.2', 'GNU ed 1.22.6']
    if action == 'remove':
        lines += ['(1/4) Purging ed (1.22.6-r0)', '(2/4) Purging jq (1.8.2-r0)',
                  '(3/4) Purging oniguruma (6.9.10-r0)', '(4/4) Purging tree (2.3.2-r0)',
                  'Executing busybox-1.38.0-r13.trigger', f'OK: {guest.base_size} in 26 packages']
    return [*lines, full if action in ('install', 'verify') else bare, *history]


def linux_notice(line):
    """Two asynchronous Linux messages seen on the shared serial port under TCG."""
    return re.fullmatch(r'\[\s*\d+\.\d+\] (?:random: crng init done|hrtimer: interrupt took \d+ ns)',
                        line) is not None


def check_serial(serial, cpus, system, action, history, *, baseline=False, guest=ARM):
    """The heredoc echoes format strings. Only its output has these full lines."""
    error = disk_shutdown_error(serial)
    require(error is None, error)
    text = serial.decode().replace('\r', '')
    require(not any(s in text for s in ('[ !! ]', 'Kernel panic', 'panicked at', 'ERROR:', ' BUG: ', 'Oops:')),
            'unexpected boot or guest diagnostic')
    lines = text.splitlines()
    for marker in ['ALPINE-BEGIN', 'ALPINE-END', 'STATUS-0']:
        require(lines.count(marker) == 1, f'expected exactly one {marker} line')
    require([line for line in lines if line.startswith('STATUS-')] == ['STATUS-0'],
            'ambiguous shell status')
    start, end, status = [lines.index(s) for s in ('ALPINE-BEGIN', 'ALPINE-END', 'STATUS-0')]
    require(start < end < status, 'out-of-order observation')
    entry = 'CPL3' if guest.arch == 'x86_64' else 'EL0'
    first = f'Keruba {entry} /sbin/init entry=' if system == 'keruba' else 'Run /sbin/init as init process'
    markers = [first, f'OpenRC 0.64.3 is starting up {system_name(system, baseline=baseline)} ({guest.arch})',
               ' * Mounting /proc ... [ ok ]', ' * Mounting /run ... [ ok ]',
               ' * Caching service dependencies ... [ ok ]',
               ' * Setting hostname to alpine from /etc/hostname ... [ ok ]',
               ' * Starting local ... [ ok ]', 'alpine:~# ']
    rest = '\n'.join(lines[:start])
    for marker in markers:
        _, found, rest = rest.partition(marker)
        require(found, f'missing boot event {marker!r}')
    shutdown = '\n'.join(lines[status+1:])
    require(' * Stopping local ... [ ok ]' in shutdown, 'missing OpenRC shutdown')
    if system == 'keruba':
        require(shutdown.endswith('Keruba power down'), 'incomplete Keruba shutdown')
        if cpus > 1:
            require(lines[:start].count(f'Keruba SMP online={cpus}') == 1
                    and SMOKE['guest_workers_parked'](lines[status+1:], cpus), 'incomplete SMP cycle')
    else:
        require('EXT4-fs (vda): re-mounted ' in shutdown and ' ro.' in shutdown
                and shutdown.endswith('reboot: Power down'), 'incomplete Linux shutdown')

    observed = []
    for line in lines[start+1:end]:
        if system == 'linux' and linux_notice(line):
            continue
        if line.startswith('\t'):
            match = re.fullmatch(r'\t(.+) \(0x[0-9a-f]+\)', line)
            require(match, f'unexpected shared object line {line!r}')
            line = match[1]
        observed.append(line.rstrip())
    wanted = expected(cpus, system, action, history, baseline=baseline, guest=guest)
    for pos, (got, want) in enumerate(zip(observed, wanted), 1):
        require(got == want, f'observation {pos}: got {got!r}, expected {want!r}')
    require(len(observed) == len(wanted), 'extra or missing observation')
    return hashlib.sha256(('\n'.join(observed) + '\n').encode()).hexdigest()


def verify_file(path, expected_sha):
    digest = sha(path)
    require(digest == expected_sha, f'wrong SHA-256 for {path}: {digest}')
    return digest


def write_json(path, data):
    with path.open('x') as stream:
        json.dump(data, stream, indent=2, sort_keys=True)
        stream.write('\n')


def boot_command(qemu, kernel, disk, cpus, *, system='keruba', guest=ARM, accel=None):
    x86 = guest.arch == 'x86_64'
    command = DISK['fixture_command'](qemu, kernel, None, disk, cpus=cpus, root=True, x86=x86, accel=accel)
    if x86 and system == 'linux':
        # Linux's jq may block on getrandom until the guest's entropy pool is ready.
        command += ['-object', 'rng-random,filename=/dev/urandom,id=rng0',
                    '-device', 'virtio-rng-pci,disable-legacy=on,rng=rng0']
    return command


def run_boot(case, disk, qemu, kernel, cpus, action, timeout, *, system='keruba', guest=ARM, accel=None):
    case.mkdir()
    shutil.copyfile(disk, case / 'root.img')
    command = boot_command(qemu, kernel, case / 'root.img', cpus, system=system, guest=guest, accel=accel)
    requests = drive(case.name, action, arch=guest.arch)
    (case / 'stdin.bin').write_bytes(b''.join(send for _, send in requests))
    write_json(case / 'argv.json', command)
    _, _, status = SMOKE['boot'](command, timeout, case, drive=requests)
    write_json(case / 'status.json', status)


def inspect_boot(case, qemu, kernel, cpus, system, action, history, before, *, baseline=False,
                 guest=ARM, accel=None):
    disk = case / 'root.img'
    x86 = guest.arch == 'x86_64'
    command = boot_command(qemu, kernel, disk, cpus, system=system, guest=guest, accel=accel)
    require(json.loads((case / 'argv.json').read_text()) == command, 'unexpected QEMU command')
    require((case / 'status.json').read_bytes() == b'0\n', 'nonzero QEMU exit')
    require(not (case / 'qemu-stderr.bin').read_bytes(), 'unexpected QEMU stderr')
    sent = b''.join(data for _, data in drive(case.name, action, arch=guest.arch))
    require((case / 'stdin.bin').read_bytes() == sent, 'wrong serial input')
    observation = check_serial((case / 'serial.bin').read_bytes(), cpus, system, action, history,
                               baseline=baseline, guest=guest)
    after = sha(disk)
    require(before != after, 'disk unchanged despite guest writes')
    fsck = EXT4['check'](disk, x86=x86)
    paths = ['serial.bin', 'stdin.bin', 'argv.json', 'qemu-stderr.bin', 'status.json']
    return {'boot': case.name, 'disk_before': before, 'disk_after': after,
            'observations_sha256': observation, 'e2fsck': fsck.splitlines()[-1],
            'sha256': {file: sha(case / file) for file in paths}}


def prepare(args, out, *, x86=False, create=BASE['create']):
    out.mkdir(mode=0o700, parents=True)
    qemu = SMOKE['executable'](args.qemu)
    version = subprocess.check_output([qemu, '--version'], text=True).splitlines()[0]
    pin = f'QEMU emulator version {REF.QEMU_VERSION}'
    if not x86:
        require(version == pin or version.startswith(pin + ' '), 'unexpected QEMU version')
    kernel = args.kernel
    if kernel is None:
        command = ['bash', 'scripts/linux_build.sh', '--disk']
        if x86:
            command.append('--x86_64')
        build = subprocess.check_output(command, text=True, cwd=ROOT)
        kernel = Path(build.splitlines()[-1])
    shutil.copyfile(kernel.expanduser(), out / 'keruba.Image')
    shutil.copyfile(args.linux_image.expanduser(), out / 'linux.Image')
    if args.disk:
        shutil.copyfile(args.disk.expanduser(), out / 'base.img')
    else:
        create(out / 'base.img')
    machine = {'qemu': qemu, 'version': version, 'sha256': sha(Path(qemu)),
               'cpus': [args.cpus] if args.cpus else [1, 4]}
    if x86:
        machine['accel'] = args.accel
    write_json(out / 'machine.json', machine)


def run(args, *, guest=ARM, root_sha=ROOT_SHA, linux_sha=REF.LINUX_IMAGE_SHA,
        schema=SCHEMA, create=BASE['create']):
    out = args.out.expanduser().resolve()
    path = out / 'result.json'
    x86 = guest.arch == 'x86_64'
    if args.review:
        recorded = json.loads(path.read_text())
        allowed = (schema,) if x86 else (schema, BASELINE_SCHEMA)
        schema = recorded['schema']
        require(schema in allowed, 'unexpected evidence schema')
    else:
        prepare(args, out, x86=x86, create=create)
    machine = json.loads((out / 'machine.json').read_text())
    qemu = machine['qemu']
    require(machine['cpus'] in ([1], [4], [1, 4]), 'unexpected CPU plan')
    version = machine['version']
    accel = machine.get('accel')
    verify_file(Path(qemu), machine['sha256'])
    if x86:
        require(accel in ('kvm', 'tcg'), 'unexpected accelerator')
        require(version == subprocess.check_output([qemu, '--version'], text=True).splitlines()[0],
                'unexpected QEMU version')
    else:
        require(version.split()[:4] == ['QEMU', 'emulator', 'version', REF.QEMU_VERSION],
                'unexpected QEMU version')
    verify_file(out / 'base.img', root_sha)
    verify_file(out / 'linux.Image', linux_sha)
    EXT4['check'](out / 'base.img', x86=x86)
    headers = {system: sha(out / f'{system}.Image') for system in ('linux', 'keruba')}
    boots = []
    for cpus in machine['cpus']:
        history, previous, before = [], out / 'base.img', root_sha
        for ticket, system, action in plan(cpus):
            print(f'Checking {ticket}', flush=True)
            history.append(ticket)
            kernel = out / f'{system}.Image'
            case = out / ticket
            if not args.review:
                run_boot(case, previous, qemu, kernel, cpus, action, args.timeout,
                         system=system, guest=guest, accel=accel)
            record = inspect_boot(case, qemu, kernel, cpus, system, action, history, before,
                                  baseline=schema == BASELINE_SCHEMA, guest=guest, accel=accel)
            previous, before = case / 'root.img', record['disk_after']
            boots.append(record)
    for system, digest in headers.items():
        verify_file(out / f'{system}.Image', digest)
    report = {'schema': schema, 'cpus': machine['cpus'], 'qemu_version': REF.QEMU_VERSION,
              'qemu_sha256': machine['sha256'], 'kernel_sha256': headers, 'base_sha256': root_sha,
              'session_sha256': hashlib.sha256(session(guest.arch)).hexdigest(), 'boots': boots}
    if x86:
        report.update(accel=accel, qemu_version=version)
    if args.review:
        require(report == recorded, 'record changed on independent review')
    else:
        write_json(path, report)
    print(f'PASS {len(boots)} Alpine boots and filesystem checks ({path})')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path, help='new evidence directory, or existing one for --review')
    parser.add_argument('--disk', type=Path, help='pristine base.img to copy (default: create offline)')
    parser.add_argument('--kernel', type=Path, help='disk-enabled Keruba Image (default: build)')
    parser.add_argument('--linux-image', type=Path, default=LINUX)
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--cpus', type=int, choices=(1, 4), help='default: both')
    parser.add_argument('--timeout', type=int, default=240, help='seconds per boot')
    parser.add_argument('--review', action='store_true', help='revisit captures and recheck each filesystem')
    args = parser.parse_args()
    if not 1 <= args.timeout <= 900:
        parser.error('choose a per-guest timeout between 1 and 900 seconds')
    try:
        run(args)
    except (OSError, KeyError, TypeError, ValueError, RuntimeError, subprocess.SubprocessError,
            SMOKE['SmokeError']) as error:
        sys.exit(f'Alpine check failed: {error}')


if __name__ == '__main__':
    main()
