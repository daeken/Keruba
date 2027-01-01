#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build a disposable Ubuntu Base pthread fixture and boot it on a chosen kernel."""
import argparse
import io
import json
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
IMAGES = runpy.run_path(str(HERE.parent / 'x86_64/ubuntu/images.py'))
BASE, CLOUD, X86 = (IMAGES[key] for key in ('BASE', 'CLOUD', 'X86'))
ARM = runpy.run_path(str(HERE.parent / 'ubuntu/console.py'))
disk_shutdown_error = runpy.run_path(str(HERE.parent / 'disk_shutdown.py'))['disk_shutdown_error']
BUILD = ROOT / 'target/integration/threads'
ARCHES = {'aarch64': ('arm64', 183, b'ttyAMA0'), 'x86_64': ('amd64', 62, b'ttyS0')}
CASES = tuple(f'{number:02d}' for number in range(1, 14))
LINUX = {'aarch64': ARM['LINUX'], 'x86_64': Path.home() / 'keruba-oracle/x86_64/distro/bzImage'}
GUEST = b'''set -efu
bb=/opt/keruba/busybox
export HOME=/root PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C TMPDIR=/run/pthread
read -r args </proc/cmdline
selected=
for arg in $args; do
    case "$arg" in keruba.pthread=*) selected=${arg#keruba.pthread=} ;; esac
done
case "$selected" in ''|*[!0-9,]*) exit 110 ;; esac
proc= run=
while read -r source target kind rest; do
    case "$target" in /proc) proc=$kind ;; /run) run=$kind ;; esac
done </proc/mounts
test "$proc:$run" = proc:tmpfs
"$bb" mkdir -m 1777 "$TMPDIR"
cd "$TMPDIR"
printf '\\nK-THREADS ready %s %s\\n' "$("$bb" uname -m)" "$selected"
IFS=,
set -- $selected
unset IFS
for id do
    case "$id" in 0[1-9]|1[0-3]) ;; *) exit 111 ;; esac
    printf 'K-THREADS start %s\\n' "$id"
    rc=0
    /opt/keruba/pthread "$id" || rc=$?
    printf '\\nK-THREADS end %s %u\\n' "$id" "$rc"
done
printf 'K-THREADS done\\n'
"$bb" sleep 1
'''
STAGE = '''
mv pthread.sh console.sh
''' + BASE['_BOOTSTRAP'] + '''
install -m 0755 pthread root/opt/keruba/pthread
touch -m -d "@$E2FSPROGS_FAKE_TIME" root/opt/keruba/pthread root/opt/keruba
'''


def select(cases):
    cases = tuple(cases)
    if not cases or any(case not in CASES for case in cases) or len(cases) != len(set(cases)):
        raise ValueError('select distinct pthread case IDs from 01 through 13')
    return cases


def payload(arch, binary):
    _, machine, tty = ARCHES[arch]
    data = binary.read_bytes()
    if data[:6] != b'\x7fELF\x02\x01' or int.from_bytes(data[18:20], 'little') != machine:
        raise ValueError(f'{binary} is not a native {arch} ELF')
    if arch == 'aarch64':
        source, pin, busybox, busybox_pin = (BASE[key] for key in ('ARCHIVE', 'SHA256', 'BUSYBOX', 'BUSYBOX_SHA256'))
    else:
        source, pin, busybox, busybox_pin = (IMAGES[key] for key in ('BASE_ARCHIVE', 'BASE_SHA256', 'BUSYBOX', 'BUSYBOX_SHA256'))
    original = BASE['_payload'](source, busybox, archive_sha=pin, busybox_sha=busybox_pin, tty=tty)
    stream = io.BytesIO(original)
    with tarfile.open(fileobj=stream, mode='a') as tar:
        for name, content in (('pthread.sh', GUEST), ('pthread', data)):
            member = tarfile.TarInfo(name)
            member.size = len(content)
            tar.addfile(member, io.BytesIO(content))
    return stream.getvalue()


def create(arch, binary, out):
    data = payload(arch, binary)
    config = IMAGES['PROFILES']['base']
    script = BASE['_POPULATE_ROOT'] + STAGE + BASE['_FORMAT_TO_FILE']
    out.mkdir(mode=0o700, parents=True)
    with tempfile.TemporaryDirectory(dir=out) as folder:
        image = IMAGES['_small_root'](Path(folder), script, config.size_mib << 20,
                                      config.inodes, config.uuid, input=data)
        IMAGES['_normalize_directory_hash'](config, image)
        IMAGES['_check'](config, image)
        image.rename(out / 'root.img')
    return out / 'root.img'


def command(arch, qemu, kernel, disk, cpus, cases, accel=None):
    if arch == 'aarch64':
        argv = ARM['command'](qemu, kernel, disk, cpus)
    else:
        argv = X86['qemu_command'](qemu, kernel, None, cpus=cpus, accel=accel or X86['DEFAULT_ACCEL'],
                                   network=True, disk=disk, root=True)
        argv += ['-rtc', 'base=2025-01-01T00:00:00,clock=vm']
    option = argv.index('-append') + 1
    argv[option] = argv[option].replace(' quiet ', ' ') + ' keruba.pthread=' + ','.join(select(cases))
    return argv


def observe(serial, system, arch, cases):
    if error := disk_shutdown_error(serial):
        raise RuntimeError(error)
    lines = serial.decode('utf-8', errors='replace').splitlines()
    if any(marker in serial for marker in (b'Kernel panic', b'panicked at', b'Keruba boot refused',
                                            b'BUG:', b'Oops:', b'EXT4-fs error', b'\nmount:', b'\numount:')):
        raise RuntimeError('kernel or root mount failed')
    ready = f'K-THREADS ready {arch} {",".join(cases)}'
    positions = [i for i, line in enumerate(lines) if line.startswith('K-THREADS ')]
    controls = [lines[i] for i in positions]
    if not controls or controls[0] != ready:
        raise RuntimeError('guest did not mount proc and tmpfs and select the requested cases')
    expected = [ready]
    results = []
    probe_lines = 0
    for case in cases:
        start = f'K-THREADS start {case}'
        end = re.compile(fr'K-THREADS end {case} ([0-9]+)')
        i = len(expected)
        if len(controls) <= i + 1 or controls[i] != start or not (match := end.fullmatch(controls[i + 1])):
            raise RuntimeError(f'case {case} did not return a status')
        expected.extend((start, match[0]))
        body = lines[positions[i] + 1:positions[i + 1]]
        prefix = f'KERUBA-PTHREAD {case} '
        markers = [line for line in body if line.startswith('KERUBA-PTHREAD ')]
        if any(not line.startswith(prefix) for line in markers):
            raise RuntimeError(f'unexpected probe marker during case {case}')
        probe_lines += len(markers)
        terminal = [line for line in markers if not line.startswith(f'{prefix}STEP ')]
        rc = int(match[1])
        passed = (len(terminal) == 2 and terminal[0].startswith(f'{prefix}BEGIN ')
                  and terminal[1] == terminal[0].replace(' BEGIN ', ' PASS ', 1))
        results.append((case, rc, rc == 0 and passed))
    done = 'K-THREADS done'
    if controls != [*expected, done]:
        raise RuntimeError('unexpected guest case sequence')
    if probe_lines != sum(line.startswith('KERUBA-PTHREAD ') for line in lines):
        raise RuntimeError('unexpected probe marker outside a selected case')
    tail = lines[positions[-1] + 1:]
    if system == 'keruba':
        powered_off = 'Keruba power down' in tail
    else:
        powered_off = any(line.endswith('reboot: Power down') for line in tail)
    if not powered_off:
        raise RuntimeError('guest did not complete shutdown')
    return results


def boot(args):
    cases = select(args.cases)
    disk = args.disk.expanduser().resolve(strict=True)
    if disk.stat().st_size != IMAGES['PROFILES']['base'].size_mib << 20:
        raise ValueError(f'expected a 256 MiB Ubuntu Base image at {disk}')
    if args.system == 'keruba' and not args.kernel:
        raise ValueError('--kernel is required for Keruba')
    kernel = (args.kernel or LINUX[args.arch]).expanduser().resolve(strict=True)
    name = args.qemu or f'qemu-system-{args.arch}'
    if not (qemu := shutil.which(name)):
        raise ValueError(f'QEMU not found: {name}')
    out = args.out.expanduser().resolve()
    out.mkdir(mode=0o700, parents=True)
    serial, stderr = out / 'serial.bin', out / 'stderr.bin'
    with tempfile.TemporaryDirectory(dir=out) as folder:
        copy = Path(folder) / 'root.img'
        CLOUD['_copy_file'](disk, copy)
        argv = command(args.arch, Path(qemu).absolute(), kernel, copy, args.cpus, cases, args.accel)
        sha = CLOUD['sha']
        if disk.samefile(copy) or sha(disk) != (before := sha(copy)):
            raise ValueError('wrong private Ubuntu Base boot disk')
        # A cloned immutable fixture may retain its source mode. Only the
        # independent, byte-checked boot disk should be writable by QEMU.
        copy.chmod(0o600)
        launch = {'arch': args.arch, 'system': args.system, 'cpus': args.cpus, 'cases': cases,
                  'kernel_sha256': sha(kernel), 'disk_sha256': before, 'qemu_sha256': sha(Path(qemu)),
                  'argv': list(map(str, argv))}
        (out / 'launch.json').write_text(json.dumps(launch, indent=2, sort_keys=True) + '\n')
        with serial.open('xb') as output, stderr.open('xb') as errors:
            try:
                status = subprocess.run(argv, cwd=out, stdin=subprocess.DEVNULL, stdout=output,
                                        stderr=errors, timeout=args.timeout).returncode
            except subprocess.TimeoutExpired as exc:
                raise RuntimeError(f'QEMU timed out after {args.timeout}s. See {serial} and {stderr}') from exc
        (out / 'status.json').write_text(json.dumps(status) + '\n')
        if sha(disk) != before or sha(kernel) != launch['kernel_sha256'] or sha(Path(qemu)) != launch['qemu_sha256']:
            raise RuntimeError('changed pthread input during boot')
    if status != 0:
        raise RuntimeError(f'QEMU exited {status}. See {serial} and {stderr}')
    if stderr.stat().st_size:
        raise RuntimeError(f'QEMU reported diagnostics. See {serial} and {stderr}')
    try:
        results = observe(serial.read_bytes(), args.system, args.arch, cases)
    except RuntimeError as exc:
        raise RuntimeError(f'{exc}. See {serial} and {stderr}') from exc
    for case, rc, passed in results:
        print(f'{case} {"PASS" if passed else "FAIL"} exit={rc}')
    print(f'Raw serial and QEMU stderr in {out}')
    return all(passed for _, _, passed in results)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    actions = cli.add_subparsers(dest='action', required=True)
    make = actions.add_parser('create', help='build a 256 MiB root from cached Ubuntu Base and BusyBox')
    make.add_argument('arch', choices=ARCHES)
    make.add_argument('out', type=Path, help='new fixture directory')
    make.add_argument('--binary', type=Path, help='use a specific native pthread probe')
    run = actions.add_parser('run', help='boot a private disk copy on this QEMU host')
    run.add_argument('arch', choices=ARCHES)
    run.add_argument('system', choices=('linux', 'keruba'))
    run.add_argument('disk', type=Path, help='pristine root.img from create')
    run.add_argument('out', type=Path, help='new directory for raw serial and stderr')
    run.add_argument('--kernel', type=Path, help='custom kernel or Keruba image')
    run.add_argument('--qemu', help='QEMU binary or local launcher')
    run.add_argument('--accel', choices=('kvm', 'tcg'), help='x86-64 accelerator')
    run.add_argument('--cpus', type=int, choices=(1, 2, 3, 4), default=1)
    run.add_argument('--cases', nargs='+', choices=CASES, default=CASES)
    run.add_argument('--timeout', type=int, default=120, help='wall-clock seconds per boot')
    args = cli.parse_args(argv)
    try:
        if args.action == 'create':
            binary = args.binary or BUILD / f'pthread-{ARCHES[args.arch][0]}'
            print(create(args.arch, binary.expanduser(), args.out.expanduser().resolve()))
            return 0
        if args.timeout < 1 or (args.accel and args.arch != 'x86_64'):
            cli.error('use a positive timeout and select --accel only on x86_64')
        return 0 if boot(args) else 1
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError, tarfile.TarError) as exc:
        cli.exit(1, f'pthread Base fixture: {exc}\n')


if __name__ == '__main__':
    raise SystemExit(main())
