#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Validate the synchronization cases in one Linux control or paired Ubuntu Base captures."""

import argparse
import json
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
EXIT = runpy.run_path(str(HERE.parent / 'thread-exit/check.py'))
BASE = EXIT['BASE']
CASES = {
    '01': ('once-contention', 'initializer held and two peers reached call site',
           'all callers observed one initialization'),
    '02': ('barrier-generations', '24 generations transferred all four participant values',
           'all 48 waits elected exactly one serial participant'),
    '03': ('rwlock-transfer', 'two simultaneous readers excluded a writer',
           'writer transferred its value to the next reader'),
    '04': ('semaphore-timed', 'one post released one timed waiter',
           'empty wait timed out and a posted token remained usable'),
    '05': ('condition-broadcast', 'every broadcast released all three waiters',
           'all three predicate generations completed once per waiter'),
    '06': ('sigwait-directed', 'each sigwait received its directed blocked signal',
           'neither signal was left pending on the leader'),
    '07': ('process-shared', 'process-shared semaphores transferred request and reply',
           'process-shared mutex protected the exchanged memory value'),
}


def require(condition, detail):
    if not condition:
        raise ValueError(detail)


def payload(raw, cases):
    require(isinstance(cases, (tuple, list)) and cases and all(isinstance(case, str) and case in CASES for case in cases)
            and len(set(cases)) == len(cases), 'select distinct synchronization cases from 01 through 07')
    markers = [line.removesuffix(b'\r') for line in raw.split(b'\n') if line.startswith(b'KERUBA-PTHREAD ')]
    expected = []
    for case in cases:
        name, *steps = CASES[case]
        prefix = f'KERUBA-PTHREAD {case} '
        frames = [f'{prefix}BEGIN {name}']
        frames.extend(f'{prefix}STEP {index:02d} {step}' for index, step in enumerate(steps, 1))
        frames.append(f'{prefix}PASS {name}')
        encoded = [line.encode('ascii') for line in frames]
        start = len(expected)
        require(markers[start:start + len(encoded)] == encoded, f'case {case} emitted unexpected results')
        expected.extend(encoded)
    require(markers == expected, 'extra or misplaced pthread markers')
    return markers


def capture(folder, system):
    launch = json.loads((folder / 'launch.json').read_text())
    status = json.loads((folder / 'status.json').read_text())
    require(type(status) is int and status == 0 and not (folder / 'stderr.bin').read_bytes(),
            f'{system} QEMU status or stderr failed')
    arch, cases = launch['arch'], launch['cases']
    require(launch['system'] == system and arch in EXIT['LINUX_SHA']
            and type(launch['cpus']) is int and launch['cpus'] in (1, 4), f'wrong {system} profile')
    for field in ('kernel_sha256', 'disk_sha256', 'qemu_sha256'):
        require(re.fullmatch('[0-9a-f]{64}', launch[field]), f'invalid {system} {field}')
    if system == 'linux':
        require(launch['kernel_sha256'] == EXIT['LINUX_SHA'][arch], 'wrong pinned Linux reference')
    raw = (folder / 'serial.bin').read_bytes()
    marks = payload(raw, cases)
    require(BASE['observe'](raw, system, arch, cases) == [(case, 0, True) for case in cases],
            f'{system} case status failed')
    EXIT['machine_command'](launch['argv'])
    return launch, marks


def compare(linux, keruba):
    reference, expected = capture(linux, 'linux')
    candidate, observed = capture(keruba, 'keruba')
    for field in ('arch', 'cpus', 'cases', 'disk_sha256', 'qemu_sha256'):
        require(reference[field] == candidate[field], f'paired captures differ in {field}')
    require(EXIT['machine_command'](reference['argv']) == EXIT['machine_command'](candidate['argv']),
            'paired captures use different QEMU configurations')
    require(observed == expected, 'Linux and Keruba emitted different synchronization payloads')
    return reference['cases']


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('linux', type=Path, help='Linux Ubuntu Base capture directory')
    cli.add_argument('keruba', nargs='?', type=Path, help='optional paired Keruba Base capture directory')
    args = cli.parse_args(argv)
    try:
        if args.keruba is None:
            launch, _ = capture(args.linux, 'linux')
            print(f'Linux passed {len(launch["cases"])} synchronization cases')
        else:
            cases = compare(args.linux, args.keruba)
            print(f'Linux and Keruba matched {len(cases)} synchronization cases')
    except (OSError, ValueError, RuntimeError, TypeError, KeyError, IndexError) as error:
        cli.exit(1, f'pthread synchronization comparison: {error}\n')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
