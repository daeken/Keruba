#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Validate one Linux requeue control or compare it with a Keruba capture."""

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
    '01': ('requeue-arguments', 'empty queues returned zero and comparison used the source word',
           'negative counts and misaligned words failed without modifying either word'),
    '02': ('private-counts', 'compare mismatch and zero counts preserved the queues and same-key moves were counted',
           'one waiter woke one moved one stayed and the destination retained its original waiter'),
    '03': ('timed-bitset', 'moved waiters kept distinct wake masks at the destination',
           'the moved timed waiter expired at its original deadline and left the destination empty'),
    '04': ('shared-aliases', 'shared aliases named one queue and counted a same-key compare requeue',
           'only a shared wake on the destination offset released the moved waiter'),
    '05': ('shared-memfd', 'two writable aliases and file I/O shared data across a page boundary',
           'future-write sealing preserved existing writers and refused new writable access',
           'write sealing waited for the last writable alias and retained bytes through unmap and close'),
}


def payload(raw, cases):
    require(isinstance(cases, (tuple, list)) and cases
            and all(isinstance(case, str) and case in CASES for case in cases)
            and len(set(cases)) == len(cases), 'select distinct requeue cases from 01 through 05')
    lines = raw.split(b'\n')
    require(not lines[-1].startswith(b'KERUBA-PTHREAD '), 'unterminated requeue marker')
    observed = [line.removesuffix(b'\r') for line in lines if line.startswith(b'KERUBA-PTHREAD ')]
    expected = []
    for case in cases:
        name, *steps = CASES[case]
        prefix = f'KERUBA-PTHREAD {case} '
        expected.append(prefix + 'BEGIN ' + name)
        expected.extend(prefix + f'STEP {i:02d} ' + step for i, step in enumerate(steps, 1))
        expected.append(prefix + 'PASS ' + name)
    require(observed == [line.encode('ascii') for line in expected], 'unexpected requeue markers')
    return observed


def capture(folder, system):
    launch = json.loads((folder / 'launch.json').read_text())
    status = json.loads((folder / 'status.json').read_text())
    require(type(status) is int and status == 0 and not (folder / 'stderr.bin').read_bytes(),
            f'{system} QEMU status or stderr failed')
    arch, cpus, cases = (launch[key] for key in ('arch', 'cpus', 'cases'))
    require(launch['system'] == system and arch in EXIT['LINUX_SHA']
            and type(cpus) is int and cpus in (1, 4), f'wrong {system} profile')
    for field in ('kernel_sha256', 'disk_sha256', 'qemu_sha256'):
        require(re.fullmatch('[0-9a-f]{64}', launch[field]), f'invalid {system} {field}')
    raw = (folder / 'serial.bin').read_bytes()
    if system == 'linux':
        require(launch['kernel_sha256'] == EXIT['LINUX_SHA'][arch], 'wrong pinned Linux reference')
        header = raw.split(b'K-THREADS ready ', 1)[0]
        require(len(re.findall(rb'^\[[^\r\n]+\] Linux version 6\.12\.121 [^\r\n]+\r?$', header, re.M)) == 1,
                'missing Linux 6.12.121 boot record')
        cpu_record = f'smp: Brought up 1 node, {cpus} CPU' + ('s' if cpus != 1 else '')
        require(any(line.endswith(cpu_record.encode('ascii')) for line in header.splitlines()),
                'booted Linux CPU count differs from the launch profile')
    markers = payload(raw, cases)
    require(BASE['observe'](raw, system, arch, cases) == [(case, 0, True) for case in cases],
            f'{system} case status failed')
    return launch, markers, EXIT['machine_command'](launch['argv'])


def compare(linux, keruba):
    reference, expected, linux_command = capture(linux, 'linux')
    candidate, observed, keruba_command = capture(keruba, 'keruba')
    for field in ('arch', 'cpus', 'cases', 'disk_sha256', 'qemu_sha256'):
        require(reference[field] == candidate[field], f'paired captures differ in {field}')
    require(linux_command == keruba_command, 'paired captures use different QEMU configurations')
    require(observed == expected, 'Linux and Keruba emitted different requeue payloads')
    return reference['cases']


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('linux', type=Path, help='Linux Ubuntu Base capture directory')
    cli.add_argument('keruba', nargs='?', type=Path, help='optional paired Keruba Base capture directory')
    args = cli.parse_args(argv)
    try:
        if args.keruba is None:
            launch, _, _ = capture(args.linux, 'linux')
            print(f'Linux passed {len(launch["cases"])} futex requeue cases')
        else:
            cases = compare(args.linux, args.keruba)
            print(f'Linux and Keruba matched {len(cases)} futex requeue cases')
    except (OSError, ValueError, RuntimeError, TypeError, KeyError, IndexError) as error:
        cli.exit(1, f'pthread requeue comparison: {error}\n')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
