#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Replay the first paired pthread captures without booting a guest."""

import argparse
from pathlib import Path
import runpy

HERE = Path(__file__).resolve().parent
COMMON = runpy.run_path(str(HERE.parent / 'threads/overlap.py'))
REC = COMMON['REC']
CHECK = runpy.run_path(str(HERE / 'check.py'))
trace = runpy.run_path(str(HERE / 'trace.py'))['observe']
require = CHECK['require']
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

ARCHIVE = COMMON['Archive']('pair', REVISIONS, CASES, PINS, SOURCE, PAYLOAD)


def check(raw, system, arch, cpus, measured):
    CHECK['payload'](raw, list(CASES))
    workers = CHECK['placements'](raw, list(CASES), cpus)
    sample = None
    if measured:
        sample = trace(raw, workers, cpus)
        if cpus > 1:
            require(sample['cases']['01']['pinned_placement'], 'wrong recorded CPU assignment')
    return {'workers': {key: list(row) for key, row in workers.items()}, 'trace': sample}


def review(out):
    return ARCHIVE.review(out, check)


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
