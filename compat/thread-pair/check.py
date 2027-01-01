#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check one Ubuntu Base pthread pair capture or compare Linux and Keruba."""

import argparse
import json
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
EXIT = runpy.run_path(str(ROOT / 'compat/thread-exit/check.py'))
BASE = EXIT['BASE']
ARITHMETIC = 'both workers completed all 256 arithmetic chunks under the expected masks'
RESULT = 'both workers observed the peer result and kept independent TLS'
CASES = {
    '01': ('pair-pinned', ARITHMETIC, RESULT),
    '02': ('pair-unpinned', ARITHMETIC, RESULT),
    '03': ('pair-mappings', 'both workers preserved their page data across sixteen mapping cycles', RESULT),
}
PLACEMENT = re.compile(
    rb'K-PAIR ([0-9]{2}) tid0=([1-9][0-9]*) tid1=([1-9][0-9]*) pin0=(-1|[0-9]+) pin1=(-1|[0-9]+)'
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def selected(cases):
    require(isinstance(cases, (list, tuple)) and cases
            and all(isinstance(case, str) and case in CASES for case in cases)
            and len(set(cases)) == len(cases), 'choose distinct pthread pair cases from 01 through 03')
    return cases


def probe_lines(raw, prefix):
    return [line.removesuffix(b'\r') for line in raw.split(b'\n') if line.startswith(prefix)]


def payload(raw, cases):
    """Validate the fixed probe markers in the selected order."""
    markers = probe_lines(raw, b'KERUBA-PTHREAD ')
    index = 0
    for case in selected(cases):
        name, *steps = CASES[case]
        prefix = f'KERUBA-PTHREAD {case} '
        expected = [f'{prefix}BEGIN {name}']
        expected.extend(f'{prefix}STEP {i:02d} {step}' for i, step in enumerate(steps, 1))
        expected.append(f'{prefix}PASS {name}')
        end = index + len(expected)
        require(markers[index:end] == [line.encode('ascii') for line in expected],
                f'case {case} emitted unexpected pthread pair results')
        index = end
    require(index == len(markers), 'extra pthread pair markers')
    return markers


def placements(raw, cases, cpus=None):
    """Read the ordered TID and requested-CPU observations for trace correlation."""
    cases = selected(cases)
    lines = probe_lines(raw, (b'K-PAIR ', b'KERUBA-PTHREAD '))
    indices = [i for i, line in enumerate(lines) if line.startswith(b'K-PAIR ')]
    require(len(indices) == len(cases), 'wrong number of K-PAIR observations')
    observations = {}
    for case, i in zip(cases, indices):
        fields = PLACEMENT.fullmatch(lines[i])
        require(fields and fields[1] == case.encode('ascii'), f'invalid K-PAIR observation for case {case}')
        begin = f'KERUBA-PTHREAD {case} BEGIN {CASES[case][0]}'.encode('ascii')
        require(i > 0 and lines[i - 1] == begin, f'misplaced K-PAIR observation for case {case}')
        tid0, tid1, pin0, pin1 = map(int, fields.groups()[1:])
        require(tid0 != tid1, f'case {case} reported duplicate worker TIDs')
        if case == '02':
            require((pin0, pin1) == (-1, -1), 'unpinned case reported affinity requests')
        elif cpus is None:
            require(0 <= pin0 <= pin1, f'case {case} reported invalid affinity requests')
        else:
            require((pin0, pin1) == (0, min(1, cpus - 1)),
                    f'case {case} reported affinity requests outside the expected Base profile')
        observations[case] = (tid0, tid1, pin0, pin1)
    return observations


def capture(folder, expected_system=None, *, serial=None):
    launch = json.loads((folder / 'launch.json').read_text())
    system, arch, cpus = (launch[key] for key in ('system', 'arch', 'cpus'))
    status = json.loads((folder / 'status.json').read_text())
    require(type(status) is int and status == 0 and not (folder / 'stderr.bin').read_bytes(),
            f'{system} QEMU status or stderr failed')
    require(system in ('linux', 'keruba') and (expected_system is None or system == expected_system)
            and arch in EXIT['LINUX_SHA'] and type(cpus) is int and cpus in (1, 2, 3, 4),
            'wrong pthread pair capture profile')
    for field in ('kernel_sha256', 'disk_sha256', 'qemu_sha256'):
        require(re.fullmatch('[0-9a-f]{64}', launch[field]), f'invalid {system} {field}')
    if system == 'linux':
        require(launch['kernel_sha256'] == EXIT['LINUX_SHA'][arch], 'wrong pinned Linux reference')

    raw = (folder / 'serial.bin').read_bytes() if serial is None else serial
    cases = launch['cases']
    payload(raw, cases)
    require(BASE['observe'](raw, system, arch, cases) == [(case, 0, True) for case in cases],
            f'{system} case status failed')
    EXIT['machine_command'](launch['argv'])
    return launch, placements(raw, cases, cpus)


def compare(linux, keruba, *, keruba_serial=None):
    reference = capture(linux, 'linux')
    candidate = capture(keruba, 'keruba', serial=keruba_serial)
    before, after = reference[0], candidate[0]
    for field in ('arch', 'cpus', 'cases', 'disk_sha256', 'qemu_sha256'):
        require(before[field] == after[field], f'paired captures differ in {field}')
    require(EXIT['machine_command'](before['argv']) == EXIT['machine_command'](after['argv']),
            'paired captures use different QEMU configurations')
    return reference, candidate


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('capture', type=Path, help='Linux or Keruba Ubuntu Base capture directory')
    cli.add_argument('keruba', nargs='?', type=Path, help='paired Keruba capture if the first capture is Linux')
    cli.add_argument('--placements', action='store_true', help='show worker TIDs and requested CPU IDs')
    cli.add_argument('--require-pairs', action='store_true', help='validate the Keruba pair shutdown trace')
    args = cli.parse_args(argv)
    try:
        serial = None
        if args.require_pairs:
            serial = ((args.keruba or args.capture) / 'serial.bin').read_bytes()
        if args.keruba:
            runs = compare(args.capture, args.keruba, keruba_serial=serial)
        else:
            runs = (capture(args.capture, serial=serial),)
        trace = None
        if args.require_pairs:
            launch, observations = runs[-1]
            require(launch['system'] == 'keruba', '--require-pairs needs a Keruba capture')
            observe_trace = runpy.run_path(str(HERE / 'trace.py'))['observe']
            trace = observe_trace(serial, observations, launch['cpus'])
        for launch, observations in runs:
            system = launch['system']
            print(f'{system} passed {len(launch["cases"])} pthread pair cases')
            if args.placements:
                for case, (tid0, tid1, pin0, pin1) in observations.items():
                    print(f'{system} K-PAIR {case} tid0={tid0} tid1={tid1} pin0={pin0} pin1={pin1}')
        if trace is not None:
            print(f'keruba pair runs={trace["runs"]} tracked={trace["tracked"]} omitted={trace["omitted"]}')
            for case, sample in trace['cases'].items():
                if sample is None:
                    print(f'keruba case {case} has no paired sample')
                    continue
                message = (f'keruba case {case} pair cpu={sample["cpu"]} local={sample["local"]} '
                           f'worker={sample["worker"]} runs={sample["runs"]} overlap_ns={sample["overlap_ns"]}')
                if case == '01':
                    message += f' pinned_placement={str(sample["pinned_placement"]).lower()}'
                print(message)
    except (OSError, ValueError, RuntimeError, TypeError, KeyError, IndexError) as error:
        cli.exit(1, f'pthread pair check: {error}\n')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
