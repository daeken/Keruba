#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check or compare native robust-list captures under Ubuntu Base."""
import argparse
import json
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
BASE = runpy.run_path(str(HERE.parent / 'threads/base.py'))
LINUX_SHA = {
    'aarch64': BASE['ARM']['REF'].LINUX_IMAGE_SHA,
    'x86_64': '8a666e952fbc3f0a646c3c080f4fa04efff23da1200c13f06b1ae4d8f398d32b',
}
CASES = {
    '01': ('robust-positive', (
        'native registration returned the positive-offset head and 24-byte length',
        'child exited 81 and the owned word became OWNER_DIED',
    )),
    '02': ('robust-negative', (
        'child exited 82 and the negative-offset owned word became OWNER_DIED',
    )),
    '03': ('robust-owner-filter', (
        "child exited 83, its owned word kept WAITERS with OWNER_DIED and the parent's word was unchanged",
    )),
    '04': ('robust-pending', (
        'child exited 84 and the unlinked pending word became OWNER_DIED',
        'child exited 84 and both the linked pending word and its successor became OWNER_DIED',
    )),
    '05': ('robust-limit', (
        'child exited 85, nodes 1 through 2048 became OWNER_DIED and node 2049 kept its owner',
        'unlinked pending word also became OWNER_DIED at the traversal limit',
    )),
    '06': ('robust-exec', (
        'replacement image was live and the old shared word was OWNER_DIED with WAITERS',
        'parent released the replacement image and reaped exit 86',
    )),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def payload(raw, cases):
    """Validate each selected begin marker, observation and pass marker in order."""
    require(isinstance(cases, (list, tuple)) and cases
            and all(isinstance(case, str) and case in CASES for case in cases)
            and len(set(cases)) == len(cases), 'choose distinct native robust-list case IDs from 01 through 06')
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
                f'case {number} did not emit the expected native robust-list observations')
        pos = end
    require(pos == len(lines), 'unexpected native robust-list case payload')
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
            print(f'Linux passed {len(launch["cases"])} native robust-list cases')
        else:
            cases = compare(args.linux, args.keruba)
            print(f'Linux and Keruba matched {len(cases)} native robust-list cases')
    except (OSError, ValueError, RuntimeError, TypeError, KeyError, IndexError) as exc:
        cli.exit(1, f'native robust-list comparison: {exc}\n')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
