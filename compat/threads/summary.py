#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Validate a saved thread gate summary with a checkout and no VM artifacts."""
import argparse
from functools import cache
from pathlib import Path
import re
import runpy

if __package__:
    from . import gate
else:
    import gate


V3_SUITES = ('native', 'exit', 'sync', 'process', 'requeue', 'procfs', 'ioprio')
V4_SUITES = (*V3_SUITES, 'cpu')
V5_SUITES = (*V4_SUITES, 'affinity')
V6_SUITES = (*V5_SUITES, 'limits')
V7_SUITES = (*V6_SUITES, 'release')
V8_SUITES = (*V7_SUITES, 'files')
V9_SUITES = (*V8_SUITES, 'tid')
V10_SUITES = (*V9_SUITES, 'vm')
V11_SUITES = (*V10_SUITES, 'robust')
V12_SUITES = (*V11_SUITES, 'wake')
V13_SUITES = (*V12_SUITES, 'failed', 'interrupt')
V14_SUITES = (*V13_SUITES, 'arguments')
V15_SUITES = (*V14_SUITES, 'fdshare', 'locks')
V16_SUITES = (*V15_SUITES, 'clone3')
V17_SUITES = (*V16_SUITES, 'atfork')
V18_SUITES = (*V17_SUITES, 'capacity')
V19_SUITES = (*V18_SUITES, 'nice')
V20_SUITES = (*V19_SUITES, 'policy')
V21_SUITES = (*V20_SUITES, 'itimer')
V22_SUITES = (*V21_SUITES, 'fault')
V23_SUITES = (*V22_SUITES, 'fenv', 'wake-op')
V24_SUITES = (*V23_SUITES, 'futex2')
# Pin each generation's suite list, boot and case counts and timer setting.
COVERAGE = {
    'keruba-thread-gate/3': (V3_SUITES, 32, 48, False),
    'keruba-thread-gate/4': (V4_SUITES, 36, 53, False),
    'keruba-thread-gate/5': (V5_SUITES, 40, 59, False),
    'keruba-thread-gate/6': (V6_SUITES, 44, 65, True),
    'keruba-thread-gate/7': (V7_SUITES, 48, 69, True),
    'keruba-thread-gate/8': (V8_SUITES, 52, 75, True),
    'keruba-thread-gate/9': (V9_SUITES, 56, 80, True),
    'keruba-thread-gate/10': (V10_SUITES, 60, 86, True),
    'keruba-thread-gate/11': (V11_SUITES, 64, 92, True),
    'keruba-thread-gate/12': (V12_SUITES, 68, 98, True),
    'keruba-thread-gate/13': (V13_SUITES, 76, 110, True),
    'keruba-thread-gate/14': (V14_SUITES, 80, 116, True),
    'keruba-thread-gate/15': (V15_SUITES, 88, 128, True),
    'keruba-thread-gate/16': (V16_SUITES, 92, 136, True),
    'keruba-thread-gate/17': (V17_SUITES, 96, 141, True),
    'keruba-thread-gate/18': (V18_SUITES, 100, 145, True),
    'keruba-thread-gate/19': (V19_SUITES, 104, 146, True),
    'keruba-thread-gate/20': (V20_SUITES, 108, 148, True),
    'keruba-thread-gate/21': (V21_SUITES, 112, 151, True),
    'keruba-thread-gate/22': (V22_SUITES, 116, 153, True),
    'keruba-thread-gate/23': (V23_SUITES, 124, 158, True),
    'keruba-thread-gate/24': (V24_SUITES, 128, 164, True),
}
SHA256 = re.compile(r'[0-9a-f]{64}')
require = gate.require


def fields(value, expected, label):
    require(isinstance(value, dict) and value.keys() == set(expected), f'wrong {label} fields')


def check_hash(value, label):
    require(isinstance(value, str) and SHA256.fullmatch(value), f'invalid {label} SHA-256')


def natural(value):
    return type(value) is int and value >= 0


def check_native_boot(boot, system, cpus):
    smp = system == 'keruba' and cpus > 1
    keys = ['serial_sha256', 'workers_parked']
    fields(boot, [*keys, 'smp'] if smp else keys, 'native boot')
    check_hash(boot['serial_sha256'], 'native serial')
    parked = boot['workers_parked']
    require(parked is None if system == 'linux' else natural(parked) and parked == cpus - 1,
            'wrong native parked worker count')
    if not smp:
        return
    counters = boot['smp']
    fields(counters, ('per_cpu', 'parked', 'outstanding_at_stop', 'migrations', 'overlap_ns'), 'native SMP')
    require(all(natural(counters[key]) for key in ('parked', 'outstanding_at_stop', 'migrations', 'overlap_ns'))
            and counters['parked'] == parked, 'invalid native SMP counters')
    cores = counters['per_cpu']
    require(isinstance(cores, list) and len(cores) == cpus, 'wrong native SMP CPU count')
    returned = []
    for cpu, core in enumerate(cores):
        fields(core, ('runs', 'timer', 'drained_tid') if 'drained_tid' in core else ('runs', 'timer'), 'SMP CPU')
        runs, timer = core['runs'], core['timer']
        require(natural(runs) and natural(timer) and timer <= runs and (cpu or runs), 'invalid SMP CPU counters')
        if 'drained_tid' in core:
            require(cpu and runs and type(core['drained_tid']) is int and core['drained_tid'] == 1,
                    'unexpected SMP drained TID')
            returned.append(cpu)
    require(len(returned) <= 1 and counters['outstanding_at_stop'] == len(returned),
            'wrong native SMP outstanding worker count')


def check_native(reports, suites):
    fields(reports, (*suites, 'musl'), 'native suites')
    profiles = {f'{system}-{cpus}': (system, cpus) for cpus in gate.CPUS for system in gate.SYSTEMS}
    for name, report in reports.items():
        keys = ['boots', 'disk_sha256', 'cases']
        fields(report, keys if name == 'musl' else [*keys, 'payload_sha256'], f'{name} suite')
        check_hash(report['disk_sha256'], f'{name} disk')
        if name == 'musl':
            cases = {key: gate.MUSL['RUN']['CASES'][key][0] for key in gate.MUSL['CASES']}
        else:
            require(name in gate.SUITES, f'unavailable native suite {name}')
            suite = gate.SUITES[name]
            cases = dict(suite.cases)
            require(report['payload_sha256'] == suite.payload_sha, f'wrong {name} payload digest')
        require(report['cases'] == cases, f'wrong {name} case names')
        fields(report['boots'], profiles, f'{name} boots')
        for profile, (system, cpus) in profiles.items():
            try:
                check_native_boot(report['boots'][profile], system, cpus)
            except ValueError as exc:
                raise ValueError(f'{name} {profile}: {exc}') from exc
    return sum(len(r['boots']) for r in reports.values())


@cache
def workload_script(path):
    return runpy.run_path(str(path))


def text_lines(value):
    return isinstance(value, list) and all(isinstance(line, str) for line in value)


def recorded_output(prefix, observations):
    """Adapt the saved observation rows to the existing workload parsers."""
    require(text_lines(observations), 'invalid workload observations')
    return ['CLOUD-CHECK shared=recorded', *(prefix + line for line in observations), 'CLOUD-CHECK END']


def check_service(result, script, prior):
    starts, rounds, warmup = 5, script['ROUNDS'], script['WARMUP']
    readings = result['readings']
    require(isinstance(readings, list) and len(readings) == starts, 'invalid service reading count')
    journal = []
    for index, reading in enumerate(readings, 1):
        fds, limit, recovered, rss = (reading[key] for key in ('fds', 'limit', 'recovered', 'rss_kib'))
        require(all(natural(n) for n in (fds, limit, recovered)), 'invalid service resource counters')
        require(isinstance(rss, list) and len(rss) == rounds and all(natural(n) for n in rss),
                'invalid service RSS samples')
        measured = rss[warmup - 1:]
        journal += [f'BEGIN start={index}']
        journal += [f'STEP start={index} iteration={iteration}' for iteration in range(1, rounds + 1)]
        journal += [f'RESOURCES start={index} rounds={rounds} warmup={warmup} fds={fds} limit={limit} '
                    f'recovered={recovered} memory=vmrss rss_start_kib={measured[0]} rss_end_kib={measured[-1]} '
                    f'rss_max_kib={max(measured)} rss_samples_kib={",".join(map(str, rss))}',
                    f'PASS start={index} rows={index} child=42 signal=SIGUSR1 read=retry journal=wal integrity=ok']
    rows = result['observations']
    require(text_lines(rows), 'invalid service observations')
    split = 1 if prior is not None else starts + 1
    lines = recorded_output('KERUBA-SERVICE ', [*rows[:split], *journal, *rows[split:]])
    expected = script['observations'](lines, starts, prior)
    require(result == expected and type(result['handoff']) is bool
            and all(natural(result[key]) for key in ('starts', 'rows', 'rounds_per_start')),
            'wrong service summary or journal digest')


def check_workload(name, script, boot, cpus, prior, *, python_warnings):
    observe = script['observations']
    if name != 'python' or python_warnings or 'warning_changes' in boot:
        changes = boot.get('warning_changes')
        require(isinstance(changes, dict) and changes.get('new') == [], 'unreviewed Server warnings')
    if name == 'python':
        observe(recorded_output('THREAD-CHECK ', boot['threads']), cpus)
    elif name == 'cleanup':
        observe(recorded_output('KERUBA-CLEANUP ', boot['cleanup']))
    elif name == 'wal_exit':
        observe(recorded_output('KERUBA-WAL ', boot['wal_exit']), prior is not None)
    elif name == 'pool':
        pool = boot['pool']
        expected = observe(recorded_output('KERUBA-POOL ', pool['observations']), prior['pool'] if prior else None)
        require(type(pool['handoff']) is bool and pool == expected, 'wrong thread pool journal or handoff')
    elif name == 'service':
        check_service(boot['service'], script, prior['service'] if prior else None)


def server_observations(work, arch, system):
    platform = work['CHECK']['ARM'] if arch == 'aarch64' else work['AMD']['NATIVE']
    return work['CHECK']['expected_observations'](system, python=True, platform=platform)


def check_fsck(value):
    pattern = (r'cloudimg-rootfs: (\d+)/(\d+) files(?: \(\d+(?:\.\d+)?% non-contiguous\))?, '
               r'(\d+)/(\d+) blocks')
    match = re.fullmatch(pattern, value) if isinstance(value, str) else None
    require(match, 'missing Server e2fsck result')
    files, inodes, blocks, capacity = map(int, match.groups())
    require(0 < files <= inodes and 0 < blocks <= capacity, 'invalid Server e2fsck totals')


def check_server(reports, inputs, *, mask_fwupd_timer, python_warnings):
    fields(reports, gate.SERVER, 'Server workloads')
    pristine = reports['python']['1']['disk_sha256']
    check_hash(pristine, 'pristine Server disk')
    total = 0
    for name, (path, workload) in gate.SERVER.items():
        script = workload_script(path)
        guest = gate.digest(script['GUEST'])
        fields(reports[name], map(str, gate.CPUS), f'{name} Server CPU counts')
        for cpus in gate.CPUS:
            try:
                report = reports[name][str(cpus)]
                gate.check_server(report, inputs, workload, cpus, pristine,
                                  mask_fwupd_timer=mask_fwupd_timer)
                require(report['guest_sha256'] == guest, 'wrong guest program digest')
                boots = report['boots']
                for index, boot in enumerate(boots):
                    check_hash(boot['after'], 'Server disk after boot')
                    check_hash(boot['serial_sha256'], 'Server serial')
                    check_fsck(boot['e2fsck'])
                    expected = server_observations(script['WORK'], inputs['arch'], boot['system'])
                    require(boot['observations'] == expected, 'wrong Server boot observations')
                    require(text_lines(boot['warnings']), 'invalid Server warning list')
                    prior = boots[index - 2] if index >= 2 else None
                    check_workload(name, script, boot, cpus, prior, python_warnings=python_warnings)
                total += len(boots)
            except (ValueError, KeyError, IndexError, TypeError) as exc:
                raise ValueError(f'{name} Server {cpus} CPUs: {exc}') from exc
    return total


def validate(report, *, require_provenance=False):
    """Return the ABI and coverage counts or raise ValueError on a mismatch."""
    try:
        keys = ('schema', 'inputs', 'native', 'server')
        has_build = isinstance(report, dict) and 'build' in report
        fields(report, (*keys, 'build') if has_build else keys, 'thread gate summary')
        schema = report['schema']
        require(isinstance(schema, str) and schema in COVERAGE, 'unsupported thread gate schema')
        version = int(schema.split('/')[1])
        require(not has_build or version >= 12, 'unexpected build provenance for this thread gate schema')
        require(not require_provenance or has_build, 'thread gate summary needs build provenance')
        suites, expected_boots, expected_glibc, mask_timer = COVERAGE[schema]
        inputs = report['inputs']
        fields(inputs, ('arch', 'accel', 'kernels', 'qemu_sha256'), 'thread gate inputs')
        arch = inputs['arch']
        require(arch in gate.REC['INPUTS'], 'unsupported thread gate ABI')
        pins = gate.REC['INPUTS'][arch]
        require(inputs['accel'] == pins['accel'], 'wrong accelerator for thread gate ABI')
        kernels = inputs['kernels']
        fields(kernels, gate.SYSTEMS, 'kernel digest')
        require(kernels['linux'] == pins['linux_sha256'], 'unexpected Linux reference')
        check_hash(kernels['keruba'], 'Keruba kernel')
        if has_build:
            gate.check_build(report['build'], arch, kernels['keruba'])
        check_hash(inputs['qemu_sha256'], 'QEMU')
        native = report['native']
        native_boots = check_native(native, suites)
        glibc_cases = sum(len(row['cases']) for name, row in native.items() if name != 'musl')
        musl_cases = len(native['musl']['cases'])
        require((native_boots, glibc_cases, musl_cases) == (expected_boots, expected_glibc, 6),
                'wrong native gate coverage')
        server_boots = check_server(report['server'], inputs, mask_fwupd_timer=mask_timer,
                                    python_warnings=version >= 12)
        require(server_boots == 32, 'wrong Server gate coverage')
    except (KeyError, IndexError, TypeError) as exc:
        raise ValueError(f'malformed thread gate summary: {exc}') from exc
    return dict(arch=arch, native_boots=native_boots, server_boots=server_boots,
                glibc_cases=glibc_cases, musl_cases=musl_cases)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('report', type=Path)
    cli.add_argument('--require-provenance', action='store_true', help='require the build-host record')
    args = cli.parse_args(argv)
    try:
        counts = validate(gate.read(args.report), require_provenance=args.require_provenance)
    except (OSError, ValueError) as exc:
        cli.exit(1, f'Thread gate summary error: {exc}\n')
    print('{arch} passed summary validation for {native_boots} native and {server_boots} Server boots, '
          '{glibc_cases} glibc and {musl_cases} musl cases'.format(**counts))


if __name__ == '__main__':
    main()
