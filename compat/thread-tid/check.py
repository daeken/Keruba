#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check or compare clear-child-TID captures under Ubuntu Base."""
import argparse
import json
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
COMPAT = HERE.parent
BASE = runpy.run_path(str(COMPAT / 'threads/base.py'))
LINUX_SHA = {
    'aarch64': BASE['ARM']['REF'].LINUX_IMAGE_SHA,
    'x86_64': '8a666e952fbc3f0a646c3c080f4fa04efff23da1200c13f06b1ae4d8f398d32b',
}
CASES = {
    '01': ('tid-fork', (
        'fork child registered a marker and exited 74, parent saw the marker preserved',
    )),
    '02': ('tid-exec', (
        'fork child registered a marker and execed itself, parent saw exit 75 and the marker preserved',
    )),
    '03': ('tid-clone', (
        'CLONE_PARENT_SETTID published the live worker TID',
        'CLONE_CHILD_CLEARTID cleared the word on worker exit',
    )),
    '04': ('tid-set', (
        'set_tid_address returned the worker TID and its exit cleared the word',
    )),
    '05': ('tid-readonly', (
        'worker exit woke a requeued waiter and preserved the read-only shared word',
    )),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def payload(raw, cases):
    """Validate each selected begin marker, observation and pass marker in order."""
    require(isinstance(cases, (list, tuple)) and cases
            and all(isinstance(case, str) and case in CASES for case in cases)
            and len(set(cases)) == len(cases), 'choose distinct clear-child-TID case IDs from 01 through 05')
    lines = [line for line in raw.splitlines() if line.startswith(b'KERUBA-PTHREAD ')]
    pos = 0
    for number in cases:
        name, steps = CASES[number]
        prefix = f'KERUBA-PTHREAD {number} '
        expected = [f'{prefix}BEGIN {name}']
        expected.extend(f'{prefix}STEP {i:02d} {step}' for i, step in enumerate(steps, 1))
        expected.append(f'{prefix}PASS {name}')
        end = pos + len(expected)
        require(lines[pos:end] == [line.encode() for line in expected],
                f'case {number} did not emit the expected clear-child-TID observations')
        pos = end
    require(pos == len(lines), 'unexpected clear-child-TID case payload')
    return lines


def capture(folder, system):
    launch = json.loads((folder / 'launch.json').read_text())
    status = json.loads((folder / 'status.json').read_text())
    stderr = (folder / 'stderr.bin').read_bytes()
    require(type(status) is int and status == 0 and not stderr, f'{system} QEMU status or stderr failed')
    require(launch['system'] == system and launch['arch'] in LINUX_SHA
            and type(launch['cpus']) is int and launch['cpus'] in (1, 4), f'wrong {system} capture profile')
    for field in ('kernel_sha256', 'disk_sha256', 'qemu_sha256'):
        require(re.fullmatch('[0-9a-f]{64}', launch[field]), f'invalid {system} {field}')
    if system == 'linux':
        require(launch['kernel_sha256'] == LINUX_SHA[launch['arch']], 'wrong pinned Linux reference')
    raw = (folder / 'serial.bin').read_bytes()
    cases = launch['cases']
    markers = payload(raw, cases)
    require(BASE['observe'](raw, system, launch['arch'], cases) == [(number, 0, True) for number in cases],
            f'{system} case status failed')
    return launch, markers


def machine_command(argv):
    """Normalize paths that vary with the run while retaining the machine options."""
    require(isinstance(argv, list) and argv and all(isinstance(arg, str) for arg in argv),
            'invalid QEMU command')
    args = argv[1:]
    args[args.index('-kernel') + 1] = '$KERNEL'
    disk_index = args.index('-blockdev') + 1
    disk = json.loads(args[disk_index])
    disk['file']['filename'] = '$ROOT'
    args[disk_index] = json.dumps(disk, sort_keys=True)
    return args


def compare(linux, keruba):
    reference, expected = capture(linux, 'linux')
    candidate, observed = capture(keruba, 'keruba')
    for field in ('arch', 'cpus', 'cases', 'disk_sha256', 'qemu_sha256'):
        require(reference[field] == candidate[field], f'paired captures differ in {field}')
    require(machine_command(reference['argv']) == machine_command(candidate['argv']),
            'paired captures use different QEMU configurations')
    require(observed == expected, 'Linux and Keruba emitted different case payloads')
    return reference['cases']


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('linux', type=Path, help='pinned Linux Base capture directory')
    cli.add_argument('keruba', nargs='?', type=Path, help='paired Keruba Base capture directory')
    args = cli.parse_args(argv)
    try:
        if args.keruba is None:
            launch, _ = capture(args.linux, 'linux')
            print(f'Linux passed {len(launch["cases"])} clear-child-TID cases')
        else:
            cases = compare(args.linux, args.keruba)
            print(f'Linux and Keruba matched {len(cases)} clear-child-TID cases')
    except (OSError, ValueError, RuntimeError, TypeError, KeyError, IndexError) as exc:
        cli.exit(1, f'clear-child-TID comparison: {exc}\n')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
