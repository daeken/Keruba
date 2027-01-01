#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Recover a thread's SQLite WAL under the other kernel after an abrupt process exit."""
import argparse
from pathlib import Path
import runpy
import subprocess

HERE = Path(__file__).resolve().parent
GUEST = HERE / 'wal_exit_guest.py'
SERVICE = runpy.run_path(str(HERE.parent / 'ubuntu/service_check.py'))
WORK = SERVICE['WORK']
require = WORK['require']
TARGET = '/run/keruba-wal.py'
DATABASE = '/var/tmp/keruba-wal.db'
PRODUCE = ['worker=nonleader threads=3 committed=4 pending=32 spill=ok',
           'child=23 main-rows=0 wal=present shm=present']
RECOVER = ['recovered=4 pending=0 integrity=ok', 'persisted=5 checkpoint=truncate integrity=ok']


def drive(handoff):
    mode = 'recover' if handoff else 'produce'
    steps = WORK['send_text'](GUEST.read_text(), TARGET)
    return steps + WORK['console']([
        f'/usr/bin/python3 -I -S {TARGET} {mode} {DATABASE}; echo "KERUBA-WAL {mode}=$?"',
        'systemctl is-system-running --wait | grep -qx running && echo "KERUBA-WAL system=running"',
    ])


def observations(lines, handoff):
    SERVICE['check_units'](lines)
    actual = WORK['active_output'](lines, 'KERUBA-WAL ')
    expected = RECOVER + ['recover=0'] if handoff else PRODUCE + ['produce=0']
    require(actual == [*expected, 'system=running'], f'unexpected WAL observations: {actual!r}')
    return actual


def run(vm):
    for record, lines, prior in WORK['handoffs'](vm, drive):
        record['wal_exit'] = observations(lines, prior is not None)
        record['warning_changes'] = SERVICE['warnings'](record, vm.reference, vm.cpus,
                                                       guest=GUEST, target=TARGET, raw=vm.serial)
    vm.finish('wal-exit', GUEST)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--cloud-run', type=Path, required=True)
    parser.add_argument('--kernel', type=Path)
    parser.add_argument('--cpus', type=int, choices=(1, 4), default=4)
    parser.add_argument('--timeout', type=int, default=1800)
    parser.add_argument('--review', action='store_true')
    WORK['timer_option'](parser)
    args = parser.parse_args()
    if args.timeout < 1:
        parser.error('choose a positive timeout per boot')
    try:
        vm = WORK['Server'](args.cloud_run.resolve(strict=True), args.out.resolve(), args.kernel,
                            args.cpus, args.review, args.timeout,
                            mask_fwupd_timer=args.mask_fwupd_timer)
        run(vm)
    except (ValueError, KeyError, OSError, RuntimeError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Ubuntu WAL exit check error: {exc}\n')


if __name__ == '__main__':
    main()
