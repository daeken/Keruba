#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Replay the first paired pthread captures without booting a guest."""

import argparse
from dataclasses import replace
import json
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
REC = runpy.run_path(str(HERE.parent / 'threads/record.py'))
CHECK = runpy.run_path(str(HERE / 'check.py'))
trace = runpy.run_path(str(HERE / 'trace.py'))['observe']
require, sha = CHECK['require'], REC['sha']
RESULT = HERE.parent / 'results/thread-pair-20270101'
REVISIONS = {'serial': 'e849168f56ea87ebb4df5b3f03563fc35910c818',
             'paired': 'dd8b0916f2b8684dabfa936e89f23fa41d3ef326'}
SOURCE = '659e50d431532bd5fb67905ca8b660edc8ebe884f2b60274a7d68d84d45972fb'
PAYLOAD = 'c97f39b407d5f44b20a4f5eb5dec3b511a822d9ba01e80c33b4b995e157d3edd'
PINS = {
    'aarch64': {
        **REC['CAPACITY'].inputs['aarch64'],
        'pthread_sha256': '3075fd2882012ec4dd88fe2ad36df626dff19ba87a15d2312f31007a23006592',
        'disk_sha256': 'a06cbb83bf38332121ee4f69a1057523646e89be4d2705d0bc8ae87a3b0ec191',
        'paired_sha256': '2610a229838bfba3e7b40064e0748a56fc67c436a8e53fa8379cf175f6272b19',
    },
    'x86_64': {
        **REC['CAPACITY'].inputs['x86_64'],
        'pthread_sha256': 'd2dcfa24e83f278bb0e59401bc7f0346dcc5d1b4724c68891581525a09008071',
        'disk_sha256': 'aabefc3b4b9814da51a349715421b3b37a0c4069ae381c7b428c01e2fafdcdb9',
        'paired_sha256': '31cc3540e560da0f3b2b33babdf86c92f2ba1a270c969dee4d96edfae8aea126',
    },
}
CASES = {key: case[0] for key, case in CHECK['CASES'].items()}


def profiles():
    for short, arch in REC['ARCHES'].items():
        for cpus in range(1, 5):
            for mode in ('linux', 'serial', 'paired'):
                yield f'{mode}-{short}{cpus}', arch, cpus, mode


def observation(arch, cpus, mode, launch, raw, status, stderr, original):
    system = 'linux' if mode == 'linux' else 'keruba'
    pins = PINS[arch].copy()
    if mode == 'paired':
        pins['keruba_sha256'] = pins['paired_sha256']
    suite = replace(REC['CAPACITY'], name='pair', cases=CASES, inputs={arch: pins}, payload_sha=PAYLOAD)
    portable = REC['check_launch'](launch, arch, cpus, system, suite=suite)
    require(re.fullmatch('[a-f0-9]{64}', original) and ((original == sha(raw)) == (mode != 'linux')),
            'unexpected serial digest or redaction')
    CHECK['payload'](raw, list(CASES))
    workers = CHECK['placements'](raw, list(CASES), cpus)
    sample = None
    body = raw
    if mode == 'paired':
        sample = trace(raw, workers, cpus)
        if cpus > 1:
            require(sample['cases']['01']['pinned_placement'], 'wrong recorded CPU assignment')
        # Only remove the exact, independently validated shutdown block.
        # The original Base reviewer must still accept everything else.
        body = b''.join(line for line in raw.splitlines(keepends=True)
                        if not line.startswith(b'Keruba pair'))
    else:
        require(b'Keruba pair' not in raw, 'unexpected paired trace in control')
    smp = REC['check_boot'](body, stderr, status, arch, cpus, system, suite=suite, init_may_run=True)
    return {'launch': portable, 'qemu_status': status, 'stderr_sha256': sha(stderr),
            'serial_original_sha256': original, 'serial_retained_sha256': sha(raw),
            'workers': {key: list(row) for key, row in workers.items()}, 'smp': smp, 'trace': sample}


def report(boots):
    return {'schema': 'keruba-pthread-pair/1', 'keruba_revisions': REVISIONS, 'inputs': PINS,
            'source_sha256': SOURCE, 'linux_release': REC['LINUX'], 'payload_sha256': PAYLOAD,
            'serial_redaction': 'Linux build banner user@host field only', 'boots': boots}


def review(out):
    data = json.loads((out / 'report.json').read_bytes())
    boots = {}
    for key, arch, cpus, mode in profiles():
        old = data['boots'][key]
        boots[key] = observation(arch, cpus, mode, old['launch'], (out / f'{key}.serial.bin').read_bytes(),
                                 old['qemu_status'], b'', old['serial_original_sha256'])
    require({p.name for p in out.iterdir()} == {'.gitattributes', 'report.json', *(f'{k}.serial.bin' for k in boots)},
            'unexpected pair archive contents')
    require(REC['json_text'](data) == REC['json_text'](report(boots)), 'capture report differs from replay')
    return boots


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, nargs='?', default=RESULT)
    args = cli.parse_args()
    try:
        boots = review(args.out)
        print(f'Checked {len(boots)} boots with three cases each')
        for key, boot in boots.items():
            if (sample := boot['trace']) is not None:
                values = [str(row['overlap_ns']) if row else '-' for row in sample['cases'].values()]
                print(key, 'runs', sample['runs'], 'peak overlap (ns)', *values)
    except (OSError, ValueError, KeyError, IndexError, TypeError, RuntimeError) as exc:
        cli.exit(1, f'paired pthread archive: {exc}\n')


if __name__ == '__main__':
    main()
