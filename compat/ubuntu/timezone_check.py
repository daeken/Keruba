#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare systemd timezone notifications on fresh Ubuntu Server disk copies."""
import argparse
import hashlib
from pathlib import Path
import re
import runpy
import subprocess

HERE = Path(__file__).resolve().parent
GUEST = HERE / 'timezone_guest.py'
TARGET = '/run/keruba-timezone.py'
WORK = runpy.run_path(str(HERE / 'workload.py'))
require = WORK['require']
PREFIX = 'KERUBA-TIMEZONE '
MARKERS = ('begin=UTC', 'switch=Chicago', 'link=Chicago', 'switch=UTC',
           'link=UTC', 'logging=restored', 'exit=0')
PID1 = r'(?:systemd\[1\]: )?'
NOTICE = re.compile(PID1 + r'Timezone has been changed \(now: ([A-Za-z0-9+-]+)\)\.')
TIMER = re.compile(PID1 + r'([^\s:]+\.timer): Timezone change, recalculating next elapse\.')


def drive():
    return WORK['send_text'](GUEST.read_text(), TARGET) + WORK['console']([
        f'/usr/bin/python3 -I -S {TARGET}; echo "KERUBA-TIMEZONE exit=$?"',
    ])


def transition(lines, abbreviations):
    zone = None
    timers = set()
    for line in lines:
        if notice := NOTICE.fullmatch(line):
            require(zone is None and notice[1] in abbreviations, 'unexpected timezone notification')
            zone = notice[1]
        elif timer := TIMER.fullmatch(line):
            require(zone is not None and timer[1] not in timers, 'out-of-order or repeated timer recalculation')
            timers.add(timer[1])
    require(zone is not None, 'missing PID 1 timezone notification')
    require('fstrim.timer' in timers and len(timers) >= 12, 'incomplete timer recalculations')
    digest = hashlib.sha256(('\n'.join(sorted(timers)) + '\n').encode()).hexdigest()
    return {'abbreviation': zone, 'timer_count': len(timers), 'timers_sha256': digest,
            'fstrim_recalculated': True}


def observations(lines):
    require(not any('Failed to create timezone change event source' in line for line in lines),
            'PID 1 reported failed timezone watch setup')
    require(WORK['active_output'](lines, PREFIX) == list(MARKERS),
            'missing, failed or out-of-order timezone probe steps')
    chicago_at = lines.index(PREFIX + 'switch=Chicago')
    utc_at = lines.index(PREFIX + 'switch=UTC')
    restored_at = lines.index(PREFIX + 'logging=restored')
    require(not any(NOTICE.fullmatch(line) or TIMER.fullmatch(line)
                    for line in lines[:chicago_at] + lines[restored_at:]),
            'timezone observations outside the test')
    chicago = transition(lines[chicago_at + 1:utc_at], ('CST', 'CDT'))
    utc = transition(lines[utc_at + 1:restored_at], ('UTC',))
    require(chicago['timers_sha256'] == utc['timers_sha256'], 'different timers after restoring UTC')
    return {'chicago': chicago, 'utc': utc, 'restored': True}


def record_boot(vm, system):
    record, lines = vm.boot(system, system, drive())
    record['timezone'] = observations(lines)
    # Debug output can include transient process and bus names. Retain it
    # in the serial evidence and summarize the warning count in result.json.
    record['warning_count'] = len(record.pop('warnings'))
    return record['timezone']


def run(vm):
    linux = record_boot(vm, 'linux')
    keruba = record_boot(vm, 'keruba')
    require(linux['utc']['timers_sha256'] == keruba['utc']['timers_sha256'],
            'the paired kernels recalculated different timers')
    vm.finish('timezone', GUEST)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--cloud-run', type=Path, required=True)
    parser.add_argument('--kernel', type=Path)
    parser.add_argument('--cpus', type=int, choices=(1, 4), default=4)
    parser.add_argument('--timeout', type=int, default=1800)
    parser.add_argument('--review', action='store_true')
    args = parser.parse_args()
    if args.timeout < 1:
        parser.error('choose a positive per-boot timeout')
    try:
        vm = WORK['Server'](args.cloud_run.resolve(strict=True), args.out.resolve(), args.kernel,
                            args.cpus, args.review, args.timeout)
        run(vm)
    except (ValueError, KeyError, OSError, RuntimeError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Ubuntu timezone check error: {exc}\n')


if __name__ == '__main__':
    main()
