#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Measure work inside two concurrent Python zlib calls on Ubuntu Server."""

import argparse
import json
from pathlib import Path
import runpy
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
GUEST = HERE / 'guest.py'
TARGET = '/run/keruba-zlib.py'
SERVER = runpy.run_path(str(HERE.parent / 'threads/server_measure.py'))
TRACE = runpy.run_path(str(HERE.parent / 'thread-pair/trace.py'))
SERVICE = SERVER['THREADS']['SERVICE']
WORK, require, sha = SERVER['WORK'], SERVER['require'], SERVER['sha']
validate_build = runpy.run_path(str(HERE.parents[1] / 'scripts/linux_build_provenance.py'))['validate']
RESULT = TRACE['line_pattern']('K-ZLIB', 'cpus pid input_bytes tid0 cpu0 start0_ns end0_ns zbytes0 '
                               'tid1 cpu1 start1_ns end1_ns zbytes1')
PASS = ' tls=ok verified=2'
EXIT = 'K-ZLIB exit=0'


def drive(cpus):
    return WORK['send_text'](GUEST.read_text(), TARGET) + WORK['console']([
        f'/usr/bin/python3 -I -S {TARGET} {cpus}; echo "K-ZLIB exit=$?"',
    ])


def observations(lines, cpus):
    output = WORK['active_output'](lines, 'K-ZLIB ')
    require(len(output) == 2 and output[0].endswith(PASS) and output[1] == 'exit=0',
            'missing or failed compression result')
    values = TRACE['numbers'](RESULT, ('K-ZLIB ' + output[0].removesuffix(PASS)).encode(), 'zlib output')
    ids = values['pid'], values['tid0'], values['tid1']
    require(len(set(ids)) == 3 and all(0 < tid < 2**31 for tid in ids), 'invalid worker or process ID')
    require(cpus in (1, 4) and (values['cpus'], values['cpu0'], values['cpu1']) == (cpus, 0, cpus - 1),
            'unexpected compression CPU assignment')
    size = values['input_bytes']
    require(size == 1536 * 1024, 'changed input size')
    for i in (0, 1):
        require(0 < values[f'zbytes{i}'] < size, 'unexpected compressed size')
        require(0 <= values[f'start{i}_ns'] < values[f'end{i}_ns'] < 2**64, 'invalid zlib window')
    return values


def inspect(raw, cpus, system, measured):
    lines = WORK['CHECK']['serial_lines'](raw)
    values = observations(lines, cpus)
    result = {'zlib': values}
    if measured:
        require(system == 'keruba', 'paired measurements require Keruba')
        trace = TRACE['observe'](raw, {}, cpus, finished=EXIT.encode())
        windows = {k.removesuffix('_ns'): v for k, v in values.items()}
        result.update(TRACE['match_work'](trace, cpus, windows, pid=values['pid']))
        result['pair_runs'] = trace['runs']
        # The paired block must immediately precede the final shutdown line.
        start = len(lines) - 2 - trace['tracked']
        require(start > 0 and lines[start].startswith('Keruba pairs runs='),
                'unexpected position of pair measurements')
        lines = lines[:start] + lines[-1:]
    else:
        require(b'Keruba pair' not in raw, 'unexpected measurements on a control boot')
    if system == 'keruba':
        result['smp'] = SERVER['shutdown'](lines, cpus)
        if measured and cpus > 1:
            worker_runs = sum(cpu['runs'] for cpu in result['smp']['per_cpu'][1:])
            require(trace['runs'] <= worker_runs and trace['runs'] <= result['smp']['per_cpu'][0]['runs'],
                    'pair runs exceed CPU totals')
    return result


def run(vm, measured, provenance):
    image = vm.out / ('measured' + vm.kernels['keruba'].suffix)
    if not vm.review:
        shutil.copyfile(measured, image)
    digest = sha(image)
    require(digest == sha(measured) and digest != vm.report['kernels']['keruba'],
            'expected a distinct, unchanged measured kernel')
    vm.kernels['measured'] = image
    vm.report['kernels']['measured'] = digest
    build = json.loads(provenance.read_bytes())
    validate_build(build, vm.platform.machine, vm.report['kernels']['keruba'])
    vm.report['standard_build'] = build
    extra = drive(vm.cpus)
    sizes = []
    for label in ('linux', 'keruba', 'measured'):
        system = 'linux' if label == 'linux' else 'keruba'
        record, lines = vm.boot(label, system, extra, kernel_key=label)
        record['image'] = label
        record.update(inspect(vm.serial, vm.cpus, system, label == 'measured'))
        record['warning_changes'] = SERVICE['warnings'](record, vm.reference, vm.cpus,
                                                       guest=GUEST, target=TARGET, raw=vm.serial)
        sizes.append((record['zlib']['zbytes0'], record['zlib']['zbytes1']))
    require(len(set(sizes)) == 1, 'Linux and Keruba compression sizes disagree')
    vm.finish('thread-compression', GUEST)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path)
    cli.add_argument('--cloud-run', type=Path, required=True)
    cli.add_argument('--kernel', type=Path, required=True)
    cli.add_argument('--kernel-provenance', type=Path, required=True)
    cli.add_argument('--measured', type=Path, required=True, help='Server image built with --paired')
    cli.add_argument('--cpus', type=int, choices=(1, 4), required=True)
    cli.add_argument('--timeout', type=int, default=1800)
    cli.add_argument('--review', action='store_true')
    WORK['timer_option'](cli)
    args = cli.parse_args()
    if args.timeout < 1:
        cli.error('choose a positive timeout per boot')
    try:
        vm = WORK['Server'](args.cloud_run.resolve(strict=True), args.out.resolve(), args.kernel,
                            args.cpus, args.review, args.timeout, mask_fwupd_timer=args.mask_fwupd_timer)
        run(vm, args.measured, args.kernel_provenance)
    except (OSError, ValueError, KeyError, TypeError, RuntimeError, subprocess.SubprocessError) as exc:
        cli.exit(1, f'Ubuntu thread compression error: {exc}\n')


if __name__ == '__main__':
    main()
