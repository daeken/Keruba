#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Pair Ubuntu Server Python threads on Linux and Keruba."""
import argparse
from pathlib import Path
import runpy
import subprocess

HERE = Path(__file__).resolve().parent
GUEST = HERE / 'python_guest.py'
TARGET = '/run/keruba-threads.py'
SERVICE = runpy.run_path(str(HERE.parent / 'ubuntu/service_check.py'))
WORK = SERVICE['WORK']
require = WORK['require']


def drive(cpus):
    send = WORK['send_text'](GUEST.read_text(), TARGET)
    return send + WORK['console']([f'/usr/bin/python3 -I -S {TARGET} {cpus}; echo "THREAD-CHECK exit=$?"'])


def observations(lines, cpus):
    expected = ['append=42 joined', f'batches=8 workers=32 live=5 tls=ok affinity={cpus}',
                'timeout=ok remaining=1', 'rusage=ok', 'exit=0']
    actual = WORK['active_output'](lines, 'THREAD-CHECK ')
    require(actual == expected, f'unexpected Python thread results {actual!r}')
    return actual


def run(vm):
    extra = drive(vm.cpus)
    for system in ('linux', 'keruba'):
        record, lines = vm.boot(system, system, extra)
        record['threads'] = observations(lines, vm.cpus)
        record['warning_changes'] = SERVICE['warnings'](record, vm.reference, vm.cpus,
                                                        guest=GUEST, target=TARGET, raw=vm.serial)
    vm.finish('threads', GUEST)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--cloud-run', type=Path, required=True, help='retained paired cloud_check.py run')
    parser.add_argument('--kernel', type=Path, help='new Server image, copied into the run')
    parser.add_argument('--cpus', type=int, choices=(1, 4), default=4)
    parser.add_argument('--timeout', type=int, default=1800)
    parser.add_argument('--review', action='store_true')
    WORK['timer_option'](parser)
    args = parser.parse_args()
    try:
        vm = WORK['Server'](args.cloud_run.resolve(strict=True), args.out.resolve(), args.kernel,
                            args.cpus, args.review, args.timeout,
                            mask_fwupd_timer=args.mask_fwupd_timer)
        run(vm)
    except (ValueError, KeyError, OSError, RuntimeError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Ubuntu thread check error: {exc}\n')


if __name__ == '__main__':
    main()
