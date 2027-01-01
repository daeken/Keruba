#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the exact numbered wake observations in saved serial or native output."""

import argparse
from pathlib import Path

REQUEUED = 'private requeue moved one waiter to the protected page and left the source empty'
RELEASED = 'private wake released the moved waiter and the destination became empty'

CASES = {
    '01': ('private-wake-protected',
           'private wake and private bitset wake returned zero on a protected page'),
    '02': ('private-wait-protected',
           'private bitset wait returned EFAULT on a protected page',
           'private bitset wait returned EAGAIN for a mismatched readable word'),
    '03': ('shared-wake-protected',
           'non-private wake and bitset wake returned EFAULT on a protected shared page',
           'both non-private wakes returned zero after restoring page access'),
    '04': ('private-requeue-protected', REQUEUED, RELEASED),
    '05': ('private-bitset-protected', REQUEUED,
           'a disjoint private bitset wake left the moved waiter queued', RELEASED),
    '06': ('private-wake-restored',
           'private wait and wake succeeded after restoring page access'),
}


def payload(raw, cases):
    """Require complete begin, numbered step and pass markers for each selected case."""
    if (not isinstance(cases, (tuple, list)) or not cases
            or any(not isinstance(case, str) or case not in CASES for case in cases)
            or len(set(cases)) != len(cases)):
        raise ValueError('select distinct private wake cases from 01 through 06')
    lines = raw.split(b'\n')
    marker = b'KERUBA-PTHREAD '
    if lines[-1].startswith(marker):
        raise ValueError('unterminated private wake marker')
    observed = [line.removesuffix(b'\r') for line in lines if line.startswith(marker)]
    offset = 0
    for case in cases:
        name, *steps = CASES[case]
        prefix = f'KERUBA-PTHREAD {case} '
        expected = [f'{prefix}BEGIN {name}']
        expected.extend(f'{prefix}STEP {i:02d} {step}' for i, step in enumerate(steps, 1))
        expected.append(f'{prefix}PASS {name}')
        end = offset + len(expected)
        if observed[offset:end] != [line.encode('ascii') for line in expected]:
            raise ValueError(f'case {case} did not emit the expected private wake observations')
        offset = end
    if offset != len(observed):
        raise ValueError('unexpected private wake markers')


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('serial', type=Path, nargs='+', help='saved serial or native output')
    cli.add_argument('--cases', nargs='+', choices=CASES, default=tuple(CASES))
    args = cli.parse_args(argv)
    for path in args.serial:
        try:
            payload(path.read_bytes(), args.cases)
        except (OSError, ValueError) as exc:
            cli.exit(1, f'{path}: {exc}\n')
        print(f'{path}: verified {len(args.cases)} private wake cases')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
