#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run or independently review the paired Linux and Keruba thread gate on one ABI."""
import argparse
from dataclasses import replace
import hashlib
import json
from pathlib import Path
import runpy
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ALPINE = HERE.parent / 'alpine/threads'
check_build = runpy.run_path(str(HERE.parents[1] / 'scripts/linux_build_provenance.py'))['validate']
MUSL = runpy.run_path(str(ALPINE / 'record.py'))
REC = MUSL['SHARED']
SUITES = {**REC['SUITES'], 'wake': REC['PLACED_WAKE'],
          'fenv': REC['FENV'], 'wake-op': REC['WAKE_OP'], 'futex2': REC['FUTEX2']}
CPUS = (1, 4)
SYSTEMS = ('linux', 'keruba')
SERVER = {
    'python': (HERE / 'check.py', 'threads'),
    'pool': (HERE / 'pool.py', 'thread-pool'),
    'service': (HERE.parent / 'ubuntu/service_check.py', 'service'),
    'wal_exit': (HERE / 'wal_exit.py', 'wal-exit'),
    'cleanup': (HERE.parent / 'ubuntu/cleanup_check.py', 'cleanup'),
}
require = REC['require']


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def run(script, *args):
    subprocess.run([sys.executable, '-B', script, *map(str, args)], check=True)


def read(path):
    return json.loads(path.read_bytes())


def native_result(raw, counters):
    result = {'serial_sha256': REC['sha'](raw),
              'workers_parked': counters['parked'] if counters is not None else None}
    if counters is not None and 'per_cpu' in counters:
        result['smp'] = counters
    return result


def glibc_capture(folder, suite, inputs, cpus, system, disk):
    arch = inputs['arch']
    key = 'qemu_executable_sha256' if arch == 'aarch64' else 'qemu_launcher_sha256'
    # A rebuilt fixture may have a new filesystem identity. The test protocol
    # and its exact payload are fixed, and every boot must use the supplied disk.
    pins = {**suite.inputs[arch], 'disk_sha256': disk, key: inputs['qemu_sha256'],
            'keruba_sha256': inputs['kernels']['keruba']}
    current = replace(suite, inputs={arch: pins})
    REC['check_launch'](read(folder / 'launch.json'), arch, cpus, system, suite=current)
    raw = (folder / 'serial.bin').read_bytes()
    # BusyBox forks the final poweroff applet. Its parent may still be in
    # userspace when the child shuts down, even after all test workers joined.
    counters = REC['check_boot'](REC['shareable_serial'](raw, system), (folder / 'stderr.bin').read_bytes(),
                                  read(folder / 'status.json'), arch, cpus, system, suite=current,
                                  init_may_run=True)
    return native_result(raw, counters)


def musl_capture(folder, inputs, cpus, system, disk):
    arch = inputs['arch']
    profile = 'arm-tcg' if arch == 'aarch64' else 'x86-kvm'
    boot = MUSL['Boot'](profile, cpus, 'linux' if system == 'linux' else 'after', '')
    launch = MUSL['RUN']['check_launch'](read(folder / 'launch.json'))
    expected = MUSL['launch_for'](boot)
    expected['sha256'] = {'disk': disk, 'kernel': inputs['kernels'][system], 'qemu': inputs['qemu_sha256']}
    require(launch == expected, f'wrong Alpine launch for {system}/{cpus}')
    raw = (folder / 'serial.bin').read_bytes()
    _, counters = MUSL['check_serial'](REC['shareable_serial'](raw, system),
                                       (folder / 'qemu-stderr.bin').read_bytes(),
                                       read(folder / 'status.json'), boot, init_may_run=True)
    return native_result(raw, counters)


def native(args, inputs, *, existing_only=False):
    reports = {}
    for name in (*SUITES, 'musl'):
        suite = SUITES.get(name)
        cases = suite.cases if suite else MUSL['CASES']
        fixture = (args.fixtures / f'{name}.img').resolve(strict=True)
        disk = digest(fixture)
        boots = {}
        for cpus in CPUS:
            for system in SYSTEMS:
                key = f'{system}-{cpus}'
                folder = args.out / name / key
                if existing_only and not folder.exists():
                    continue
                print(f'Checking {args.arch} {name} {key}', flush=True)
                if not args.review and not existing_only and not (args.resume and folder.exists()):
                    kernel = args.linux if system == 'linux' else args.kernel
                    script = HERE / 'base.py' if suite else ALPINE / 'run.py'
                    accel = ['--accel', 'kvm'] if args.arch == 'x86_64' else []
                    run(script, 'run', args.arch, system, fixture, folder, '--kernel', kernel,
                        '--cpus', cpus, '--qemu', args.qemu, '--timeout', 210, *accel, '--cases', *cases)
                if suite:
                    boots[key] = glibc_capture(folder, suite, inputs, cpus, system, disk)
                else:
                    boots[key] = musl_capture(folder, inputs, cpus, system, disk)
        require(digest(fixture) == disk, f'{name} fixture changed during comparison')
        report = {'disk_sha256': disk, 'boots': boots,
                  'cases': dict(cases) if suite else {key: MUSL['RUN']['CASES'][key][0] for key in cases}}
        if suite:
            report['payload_sha256'] = suite.payload_sha
        reports[name] = report
    return reports


def check_server(report, inputs, workload, cpus, pristine, *, mask_fwupd_timer=False):
    require(report['arch'] == inputs['arch'] and report['workload'] == workload
            and type(report['cpus']) is int and report['cpus'] == cpus, 'wrong Server workload or CPU count')
    require(report['kernels'] == inputs['kernels'] and report['qemu_sha256'] == inputs['qemu_sha256'],
            'different kernel or QEMU in Server run')
    require(report['disk_sha256'] == pristine, 'different pristine Server root')
    expected = [('linux', 'linux'), ('keruba', 'keruba')]
    require(workload in {name for _, name in SERVER.values()}, 'unknown Server workload')
    if workload in ('thread-pool', 'service', 'wal-exit'):
        expected += [('linux-to-keruba', 'keruba'), ('keruba-to-linux', 'linux')]
    boots = report['boots']
    require([(b['case'], b['system']) for b in boots] == expected, 'wrong Server boot sequence')
    for i, boot in enumerate(boots):
        if mask_fwupd_timer:
            require(boot.get('masked_timer') == 'fwupd-refresh.timer', 'wrong firmware timer state')
        else:
            require('masked_timer' not in boot, 'unexpected firmware timer option')
        before = pristine if i < 2 else boots[i - 2]['after']
        require(type(boot['cpus']) is int and boot['cpus'] == cpus
                and boot['before'] == before and boot['after'] != before,
                'wrong CPU count or broken Server disk handoff')


def server(args, inputs, *, existing_only=False):
    pristine = digest(args.cloud_run / 'pristine.img')
    reports = {}
    for name, (script, workload) in SERVER.items():
        reports[name] = {}
        for cpus in CPUS:
            folder = args.out / f'{name}-{cpus}'
            if existing_only and not folder.exists():
                continue
            options = [folder, '--cloud-run', args.cloud_run, '--kernel', args.kernel, '--cpus', cpus,
                       '--mask-fwupd-timer']
            if not args.review and not existing_only and not (args.resume and folder.exists()):
                run(script, *options)
            # Each reviewer replays the exact console requests and results,
            # checks private disk ancestry and runs the offline disk checks.
            run(script, *options, '--review')
            report = read(folder / 'result.json')
            check_server(report, inputs, workload, cpus, pristine, mask_fwupd_timer=True)
            reports[name][str(cpus)] = report
    return reports


def inputs_for(args):
    linux = digest(args.linux)
    require(linux == REC['INPUTS'][args.arch]['linux_sha256'], 'unexpected Linux reference')
    keruba = digest(args.kernel)
    require(args.kernel_sha256 is None or keruba == args.kernel_sha256,
            f'Keruba image differs from the selected build (found {keruba})')
    return {'arch': args.arch, 'accel': 'tcg' if args.arch == 'aarch64' else 'kvm',
            'kernels': {'linux': linux, 'keruba': keruba}, 'qemu_sha256': digest(args.qemu)}


def build_for(path, inputs):
    if path is None:
        return None
    record = read(path)
    check_build(record, inputs['arch'], inputs['kernels']['keruba'])
    return record


def compare(args, inputs):
    parts = {}
    if args.part != 'server':
        parts['native'] = native
    if args.part != 'native':
        parts['server'] = server
    if args.resume:
        # Refuse a mixed or failed set before spending time on any new
        # guests. Never delete, replace or finish a partial capture in place.
        for check in parts.values():
            check(args, inputs, existing_only=True)
    return {name: check(args, inputs) for name, check in parts.items()}


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('arch', choices=('aarch64', 'x86_64'))
    cli.add_argument('out', type=Path)
    cli.add_argument('--kernel', required=True, type=Path)
    cli.add_argument('--kernel-sha256', help='expected digest from the build host, checked before launch')
    cli.add_argument('--kernel-provenance', type=Path,
                     help='check the build-host record and include it in a complete report')
    cli.add_argument('--linux', required=True, type=Path)
    cli.add_argument('--qemu')
    cli.add_argument('--fixtures', type=Path, help='directory containing one native image per suite')
    cli.add_argument('--cloud-run', type=Path, help='retained Ubuntu Server cloud comparison')
    cli.add_argument('--part', choices=('all', 'native', 'server'), default='all')
    mode = cli.add_mutually_exclusive_group()
    mode.add_argument('--review', action='store_true', help='verify existing boots without starting any VMs')
    mode.add_argument('--resume', action='store_true',
                      help='review existing captures first, then run only missing comparisons')
    cli.add_argument('--report', type=Path, help='save a complete reviewed summary at a new path')
    args = cli.parse_args(argv)
    if args.part != 'server' and not args.fixtures:
        cli.error('--fixtures is required for native boots')
    if args.part != 'native' and not args.cloud_run:
        cli.error('--cloud-run is required for Server boots')
    if args.report and (args.report.exists() or args.part != 'all'):
        cli.error('--report needs a fresh path and the complete gate')
    try:
        name = args.qemu or f'qemu-system-{args.arch}'
        require(qemu := shutil.which(name), f'QEMU not found: {name}')
        args.qemu = Path(qemu).absolute()
        inputs = inputs_for(args)
        report = {'schema': 'keruba-thread-gate/24', 'inputs': inputs}
        build = build_for(args.kernel_provenance, inputs)
        if build is not None:
            report['build'] = build
        report.update(compare(args, inputs))
        require(inputs_for(args) == inputs, 'thread gate inputs changed')
        require(build_for(args.kernel_provenance, inputs) == build, 'build provenance changed')
        if args.report:
            with args.report.open('x') as stream:
                stream.write(REC['json_text'](report))
        print(f'PASS {args.arch} threads ({args.part})')
    except (OSError, KeyError, IndexError, TypeError, ValueError, RuntimeError,
            subprocess.SubprocessError) as exc:
        cli.exit(1, f'Thread gate: {exc}\n')


if __name__ == '__main__':
    main()
