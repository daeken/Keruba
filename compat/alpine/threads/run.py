#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run or review an independent set of native Alpine pthread cases."""

import argparse
import hashlib
import json
import math
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
SMOKE = runpy.run_path(str(ROOT / 'scripts/linux_smoke.py'))
DISK = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
ARM_NETWORK = runpy.run_path(str(ROOT / 'compat/dropbear/run-ssh-reference.py'))
THREAD_RECORD = runpy.run_path(str(ROOT / 'compat/threads/record.py'))
LINUX_SHA = runpy.run_path(str(ROOT / 'compat/thread-exit/check.py'))['LINUX_SHA']
shutdown_error = runpy.run_path(str(ROOT / 'compat/disk_shutdown.py'))['disk_shutdown_error']
CASES = {
    '01': ('create-join-tls', 'two live workers had distinct initialized TLS and errno storage',
           'both joins returned their own token and kept the leader TLS'),
    '02': ('condition-handoff', 'condition waiter released its mutex before the leader published',
           'condition signal delivered the value and waiter acknowledged under the mutex'),
    '03': ('condition-broadcast', 'three condition waiters released the shared mutex',
           'every waiter observed all three broadcast generations'),
    '04': ('condition-timeout', 'empty condition wait began with an absolute monotonic deadline',
           'wait returned ETIMEDOUT after the deadline with its mutex reacquired'),
    '05': ('worker-fork', 'musl worker forked with the original leader still live',
           'worker reaped its child and joined with the leader TLS intact'),
    '06': ('repeat-join', 'start 128 create and join iterations with fresh TLS',
           'all natural returns and explicit pthread_exit values reached the joiner'),
}


def require(condition, detail):
    if not condition:
        raise ValueError(detail)


def select(cases):
    require(isinstance(cases, (list, tuple)) and cases
            and all(isinstance(case, str) and case in CASES for case in cases)
            and len(set(cases)) == len(cases), 'select distinct case IDs from 01 to 06')
    return tuple(cases)


def probe_markers(case):
    name, *steps = CASES[case]
    prefix = f'MUSL-THREAD {case} '
    markers = [prefix + 'BEGIN ' + name]
    markers.extend(prefix + f'STEP {n:02d} ' + text for n, text in enumerate(steps, 1))
    markers.append(prefix + 'PASS ' + name)
    return [line.encode('ascii') for line in markers]


def observe(raw, arch, system, cases):
    cases = select(cases)
    if error := shutdown_error(raw):
        raise ValueError(error)
    require(not any(marker in raw for marker in (b'Kernel panic', b'kernel panic:', b'panicked at',
                                                  b'Keruba boot refused', b'EXT4-fs error',
                                                  b'Oops:', b'BUG:', b'\nmount:')),
            'kernel or root mount failed')
    lines = [line.removesuffix(b'\r') for line in raw.split(b'\n')]
    positions = [i for i, line in enumerate(lines) if line.startswith(b'MUSL-THREADS ')]
    frames = [lines[i] for i in positions]
    ready = f'MUSL-THREADS ready {arch} {",".join(cases)}'.encode()
    require(len(frames) == 2 * len(cases) + 2 and frames[0] == ready and frames[-1] == b'MUSL-THREADS done',
            'guest did not complete the selected case sequence')
    results = []
    seen = 0
    for i, case in enumerate(cases):
        start, end = 2 * i + 1, 2 * i + 2
        require(frames[start] == f'MUSL-THREADS start {case}'.encode(), f'missing case {case} start')
        status = re.fullmatch(fr'MUSL-THREADS end {case} ([0-9]{{1,3}})'.encode(), frames[end])
        require(status is not None and int(status[1]) <= 255, f'missing case {case} status')
        markers = [line for line in lines[positions[start] + 1:positions[end]]
                   if line.startswith(b'MUSL-THREAD ')]
        seen += len(markers)
        rc = int(status[1])
        results.append((case, rc, rc == 0 and markers == probe_markers(case)))
    require(seen == sum(line.startswith(b'MUSL-THREAD ') for line in lines),
            'unexpected probe markers outside a case')
    tail = lines[positions[-1] + 1:]
    if system == 'linux':
        require(b'Linux version 6.12.121 ' in raw and b'rootfstype=ext4 ro init=/sbin/init' in raw
                and any(line.endswith(b'reboot: Power down') for line in tail),
                'Linux control did not boot with a read-only root and shut down')
    else:
        require(b'Keruba root /dev/vda ext4 read_only=true' in raw and b'Keruba power down' in tail,
                'Keruba did not boot with a read-only root and shut down')
    return results


def sha(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + '\n')


def command_for(arch, qemu, kernel, disk, cpus, cases, accel):
    if arch == 'x86_64':
        command = DISK['X86']['qemu_command'](qemu, kernel, None, cpus=cpus, accel=accel,
                                             network=True, disk=disk, root=True, readonly=True)
        command += ['-rtc', 'base=2025-01-01T00:00:00,clock=vm']
    else:
        command = DISK['fixture_command'](qemu, kernel, None, disk, cpus=cpus, root=True, readonly=True)
        network = ARM_NETWORK['qemu_command'](qemu, kernel, '', None, None, cpus=cpus)
        nic = command.index('-nic')
        command[nic:nic + 2] = network[network.index('-netdev'):network.index('-kernel')]
    option = command.index('-append') + 1
    command[option] = command[option].replace(' quiet ', ' ') + ' keruba.musl_threads=' + ','.join(cases)
    return command


def boot(args, out):
    cases = select(args.cases)
    disk = args.disk.expanduser().resolve(strict=True)
    kernel = args.kernel.expanduser().resolve(strict=True)
    qemu = SMOKE['executable'](args.qemu or f'qemu-system-{args.arch}')
    require(disk.stat().st_size == 64 << 20, 'expected the 64 MiB Alpine thread fixture')
    paths = {'disk': disk, 'kernel': kernel, 'qemu': qemu}
    digests = {key: sha(path) for key, path in paths.items()}
    if args.system == 'linux':
        require(digests['kernel'] == LINUX_SHA[args.arch], 'unexpected pinned Linux reference image')
    command = command_for(args.arch, qemu, kernel, disk, args.cpus, cases, args.accel)
    out.mkdir(mode=0o700, parents=True)
    launch = {'arch': args.arch, 'system': args.system, 'cases': cases, 'cpus': args.cpus,
              'argv': command, 'sha256': digests}
    write_json(out / 'launch.json', launch)
    _, _, status = SMOKE['boot'](command, args.timeout, out)
    write_json(out / 'status.json', status)
    require({key: sha(path) for key, path in paths.items()} == digests, 'boot inputs changed')
    return review(out)


def check_launch(launch):
    require(isinstance(launch, dict) and set(launch) == {'arch', 'system', 'cpus', 'cases', 'argv', 'sha256'},
            'invalid boot launch')
    arch, system, cpus = (launch[key] for key in ('arch', 'system', 'cpus'))
    require(arch in LINUX_SHA and system in ('linux', 'keruba') and type(cpus) is int and cpus in (1, 4),
            'invalid boot profile')
    cases = select(launch['cases'])
    digests = launch['sha256']
    require(isinstance(digests, dict) and set(digests) == {'disk', 'kernel', 'qemu'}
            and all(isinstance(value, str) and re.fullmatch('[0-9a-f]{64}', value)
                    for value in digests.values()), 'invalid boot digests')
    if system == 'linux':
        require(digests['kernel'] == LINUX_SHA[arch], 'unexpected pinned Linux reference image')
    portable = THREAD_RECORD['portable_argv']
    try:
        actual = portable(launch['argv'])
        accel = actual[actual.index('-accel') + 1] if arch == 'x86_64' else None
        expected = portable(command_for(arch, '$QEMU', '$KERNEL', '/root.img', cpus, cases, accel))
    except (KeyError, IndexError, TypeError, ValueError) as error:
        raise ValueError('invalid Alpine QEMU command') from error
    require(actual == expected, 'QEMU command does not match the selected boot profile')
    return dict(launch, argv=actual, cases=list(cases))


def review(out):
    launch = check_launch(json.loads((out / 'launch.json').read_text()))
    status = json.loads((out / 'status.json').read_text())
    require(type(status) is int and status == 0 and not (out / 'qemu-stderr.bin').read_bytes(),
            'QEMU reported an error')
    return observe((out / 'serial.bin').read_bytes(), launch['arch'], launch['system'], launch['cases'])


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    actions = cli.add_subparsers(dest='action', required=True)
    run = actions.add_parser('run', help='boot one architecture and kernel')
    run.add_argument('arch', choices=LINUX_SHA)
    run.add_argument('system', choices=('linux', 'keruba'))
    run.add_argument('disk', type=Path)
    run.add_argument('out', type=Path)
    run.add_argument('--kernel', required=True, type=Path)
    run.add_argument('--qemu')
    run.add_argument('--cpus', type=int, choices=(1, 4), default=1)
    run.add_argument('--accel', choices=('tcg', 'kvm'), help='x86 only, default: tcg')
    run.add_argument('--cases', nargs='+', choices=CASES, default=tuple(CASES))
    run.add_argument('--timeout', type=float, default=180)
    actions.add_parser('review', help='verify a retained capture').add_argument('out', type=Path)
    args = cli.parse_args()
    out = args.out.expanduser().resolve()
    try:
        if args.action == 'run':
            if not math.isfinite(args.timeout) or not 0 < args.timeout <= 900:
                cli.error('choose a positive timeout at most 900 seconds')
            if args.arch == 'aarch64' and args.accel:
                cli.error('--accel is for x86-64 only')
            args.accel = args.accel or ('tcg' if args.arch == 'x86_64' else None)
            results = boot(args, out)
        else:
            results = review(out)
        for case, status, passed in results:
            print(f'{case} {"PASS" if passed else "FAIL"} exit={status} {CASES[case][0]}')
        print(f'Raw serial and QEMU stderr in {out}', flush=True)
        return 0 if all(passed for _, _, passed in results) else 1
    except (OSError, ValueError, RuntimeError, KeyError, TypeError, SMOKE['SmokeError']) as error:
        cli.exit(1, f'Alpine threads: {error} ({out})\n')


if __name__ == '__main__':
    raise SystemExit(main())
