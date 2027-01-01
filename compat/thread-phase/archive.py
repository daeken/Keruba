#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Replay the first pthread filter work windows and aligned kernel intervals."""

import argparse
from pathlib import Path
import runpy

HERE = Path(__file__).resolve().parent
COMMON = runpy.run_path(str(HERE.parent / 'threads/overlap.py'))
REC = COMMON['REC']
CHECK = runpy.run_path(str(HERE / 'check.py'))
RESULT = HERE.parent / 'results/thread-phase-20270101'
REVISIONS = {'serial': 'e849168f56ea87ebb4df5b3f03563fc35910c818',
             'paired': 'dd8b0916f2b8684dabfa936e89f23fa41d3ef326'}
SOURCE = '2eecf4c7e7b07abf269d9fa0abf0343c9e6a37a697cd6ed7800a692a33d28206'
PAYLOAD = '85d9203a7b5ee44e386ef5b0bfa1523def20e3b36ace3649791e488a74e6f820'
PINS = {
    'aarch64': {
        **REC['CAPACITY'].inputs['aarch64'],
        'pthread_sha256': '0ed036a66a4ef3d99caebaa96a58b6a7921ea0ae1cb4bbb3297bddcad4c72246',
        'disk_sha256': '78e9c97cb1f7c54e193f658938941281226572f25f8b2b5b167b6aee944f3689',
        'paired_sha256': '2610a229838bfba3e7b40064e0748a56fc67c436a8e53fa8379cf175f6272b19',
    },
    'x86_64': {
        **REC['CAPACITY'].inputs['x86_64'],
        'pthread_sha256': '43a3f9a51b50e0f3897276b4d3f64ed45c72e5d5aa2f96dc72f7ea8a88a3668a',
        'disk_sha256': '5f90996ec87bb1f1b6791401621dc1d70487f6233d423e2f1edd59b821b05f45',
        'paired_sha256': '31cc3540e560da0f3b2b33babdf86c92f2ba1a270c969dee4d96edfae8aea126',
    },
}
ARCHIVE = COMMON['Archive']('phase', REVISIONS, {'01': 'phase-filter'}, PINS, SOURCE, PAYLOAD)


def check(raw, system, arch, cpus, measured):
    return CHECK['observe'](raw, system, arch, cpus, require_pairs=measured)


def review(out):
    return ARCHIVE.review(out, check)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, nargs='?', default=RESULT)
    args = cli.parse_args()
    try:
        boots = review(args.out)
        print(f'Checked {len(boots)} phase-filter boots')
        for key, boot in boots.items():
            if 'work_overlap_ns' in boot:
                print(key, 'overlap in both work windows (ns)', boot['work_overlap_ns'])
    except (OSError, ValueError, KeyError, IndexError, TypeError, RuntimeError) as exc:
        cli.exit(1, f'phase-filter archive: {exc}\n')


if __name__ == '__main__':
    main()
