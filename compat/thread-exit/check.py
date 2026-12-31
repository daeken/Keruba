#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare the native pthread exit cases in paired Ubuntu Base captures."""
import argparse
import json
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
BASE = runpy.run_path(str(HERE.parent / 'threads/base.py'))
CASES = {
    '01': ('cancel-read', 2),
    '02': ('cancel-condition', 2),
    '03': ('robust-recover', 2),
    '04': ('robust-unrecovered', 2),
    '05': ('robust-multiple', 2),
    '06': ('robust-blocked-waiter', 2),
    '07': ('robust-list', 1),
    '08': ('robust-owner-exit', 1),
    '09': ('robust-owner-exec', 2),
}
LINUX_SHA = {
    'aarch64': BASE['ARM']['REF'].LINUX_IMAGE_SHA,
    'x86_64': '8a666e952fbc3f0a646c3c080f4fa04efff23da1200c13f06b1ae4d8f398d32b',
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def payload(raw, cases):
    """Check the exact case names and numbered payload shape in requested order."""
    lines = [line for line in raw.splitlines() if line.startswith(b'KERUBA-PTHREAD ')]
    require(cases and len(set(cases)) == len(cases) and all(case in CASES for case in cases),
            'choose distinct exit case IDs from 01 through 09')
    pos = 0
    for number in cases:
        name, steps = CASES[number]
        prefix = f'KERUBA-PTHREAD {number} '.encode()
        begin, end = pos, pos + steps + 2
        case = lines[begin:end]
        require(len(case) == steps + 2 and case[0] == prefix + b'BEGIN ' + name.encode()
                and case[-1] == prefix + b'PASS ' + name.encode(), f'case {number} did not complete')
        for i, marker in enumerate(case[1:-1], 1):
            require(re.fullmatch(prefix + f'STEP {i:02d} '.encode() + rb'[^\r\n]+', marker),
                    f'case {number} emitted an unexpected step')
        pos = end
    require(pos == len(lines), 'unexpected exit case payload')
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
    markers = payload(raw, launch['cases'])
    results = BASE['observe'](raw, system, launch['arch'], launch['cases'])
    require(results == [(number, 0, True) for number in launch['cases']], f'{system} case status failed')
    return launch, markers


def machine_command(argv):
    """Compare the QEMU configuration independently of host file paths."""
    require(isinstance(argv, list) and argv and all(isinstance(arg, str) for arg in argv),
            'invalid QEMU command')
    args = argv[1:]
    args[args.index('-kernel') + 1] = '$KERNEL'
    index = args.index('-blockdev') + 1
    disk = json.loads(args[index])
    disk['file']['filename'] = '$ROOT'
    args[index] = json.dumps(disk, sort_keys=True)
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


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('linux', type=Path, help='Linux Base capture directory')
    cli.add_argument('keruba', type=Path, help='Keruba Base capture directory')
    args = cli.parse_args()
    try:
        cases = compare(args.linux, args.keruba)
    except (OSError, ValueError, RuntimeError, TypeError, KeyError, IndexError) as exc:
        cli.exit(1, f'pthread exit comparison: {exc}\n')
    print(f'Linux and Keruba matched {len(cases)} pthread exit cases')


if __name__ == '__main__':
    main()
