#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Verify the installed systemd-tmpfiles-clean unit on private Ubuntu Server copies."""
import argparse
from pathlib import Path
import runpy
import subprocess

HERE = Path(__file__).resolve().parent
GUEST = HERE / 'cleanup_guest.py'
TARGET = '/run/keruba-cleanup.py'
SERVICE = runpy.run_path(str(HERE / 'service_check.py'))
WORK = SERVICE['WORK']


def drive():
    return WORK['send_text'](GUEST.read_text(), TARGET) + WORK['console']([
        f'/usr/bin/python3 -I -S {TARGET}; echo "KERUBA-CLEANUP exit=$?"',
        'systemctl is-system-running --wait | grep -qx running && echo "KERUBA-CLEANUP system=running"',
    ])


def observations(lines):
    SERVICE['check_units'](lines)
    output = WORK['active_output'](lines, 'KERUBA-CLEANUP ')
    expected = ['class=idle', 'start=1 exited=0 result=success', 'start=2 exited=0 result=success',
                'exit=0', 'system=running']
    WORK['require'](output == expected, f'unexpected cleanup observations: {output!r}')
    return output


def run(vm):
    for system in ('linux', 'keruba'):
        record, lines = vm.boot(system, system, drive())
        record['cleanup'] = observations(lines)
        record['warning_changes'] = SERVICE['warnings'](record, vm.reference, vm.cpus,
                                                       guest=GUEST, target=TARGET, raw=vm.serial)
    vm.finish('cleanup', GUEST)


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
        run(WORK['Server'](args.cloud_run.resolve(strict=True), args.out.resolve(), args.kernel,
                           args.cpus, args.review, args.timeout,
                           mask_fwupd_timer=args.mask_fwupd_timer))
    except (ValueError, KeyError, OSError, RuntimeError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Ubuntu cleanup check error: {exc}\n')


if __name__ == '__main__':
    main()
