#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Validate one Linux control or paired Ubuntu Base thread/process captures."""

import argparse
import json
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
EXIT = runpy.run_path(str(HERE.parent / 'thread-exit/check.py'))
BASE = EXIT['BASE']
require = EXIT['require']
CASES = {
    '01': ('fork-sibling-wait', 'fork caller joined while its child and sibling were still live',
           'sibling observed the live child and reaped its verified process identity'),
    '02': ('exec-signal-state', 'nonleader entered exec with a pending blocked signal and a live sibling',
           'one replacement thread retained mask and pending signal with correct dispositions'),
    '03': ('signal-shared-pending', 'sender and leader observed the same process-directed blocked signal',
           'different worker consumed the signal with the sender process identity'),
    '04': ('futex-eintr', 'waiter armed a private futex wait and a handler without SA_RESTART',
           'directed signal handler ran and the pending futex returned EINTR'),
    '05': ('proc-thread-slots', 'leader and worker saw nine live threads with one process and parent identity',
           'twelve eight-worker batches each returned to one reported thread'),
}


def payload(raw, cases):
    require(isinstance(cases, (tuple, list)) and cases
            and all(isinstance(case, str) and case in CASES for case in cases)
            and len(set(cases)) == len(cases), 'select distinct thread/process cases from 01 through 05')
    markers = [line.removesuffix(b'\r') for line in raw.split(b'\n') if line.startswith(b'KERUBA-PTHREAD ')]
    position = 0
    for case in cases:
        name, *steps = CASES[case]
        prefix = f'KERUBA-PTHREAD {case} '
        expected = [prefix + 'BEGIN ' + name]
        expected.extend(prefix + f'STEP {i:02d} ' + step for i, step in enumerate(steps, 1))
        expected.append(prefix + 'PASS ' + name)
        end = position + len(expected)
        require(markers[position:end] == [line.encode('ascii') for line in expected],
                f'case {case} emitted unexpected results')
        position = end
    require(position == len(markers), 'extra or misplaced pthread markers')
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
    markers = payload(raw, cases)
    require(BASE['observe'](raw, system, arch, cases) == [(case, 0, True) for case in cases],
            f'{system} case status failed')
    command = EXIT['machine_command'](launch['argv'])
    return launch, markers, command


def compare(linux, keruba):
    reference, expected, linux_command = capture(linux, 'linux')
    candidate, observed, keruba_command = capture(keruba, 'keruba')
    for field in ('arch', 'cpus', 'cases', 'disk_sha256', 'qemu_sha256'):
        require(reference[field] == candidate[field], f'paired captures differ in {field}')
    require(linux_command == keruba_command, 'paired captures use different QEMU configurations')
    require(observed == expected, 'Linux and Keruba emitted different thread/process payloads')
    return reference['cases']


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('linux', type=Path, help='Linux Ubuntu Base capture directory')
    cli.add_argument('keruba', nargs='?', type=Path, help='optional paired Keruba Base capture directory')
    args = cli.parse_args(argv)
    try:
        if args.keruba is None:
            launch, _, _ = capture(args.linux, 'linux')
            print(f'Linux passed {len(launch["cases"])} thread/process cases')
        else:
            cases = compare(args.linux, args.keruba)
            print(f'Linux and Keruba matched {len(cases)} thread/process cases')
    except (OSError, ValueError, RuntimeError, TypeError, KeyError, IndexError) as error:
        cli.exit(1, f'pthread process comparison: {error}\n')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
