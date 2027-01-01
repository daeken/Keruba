# SPDX-License-Identifier: MIT
"""Compare a native thread probe's exact numbered steps in an LF or CRLF stream."""
import argparse
from pathlib import Path


def checker(description, table, label):
    def payload(raw, cases):
        if (not isinstance(cases, (tuple, list)) or not cases
                or any(not isinstance(key, str) or key not in table for key in cases)
                or len(set(cases)) != len(cases)):
            raise ValueError(f'select distinct {label} cases')
        lines = raw.split(b'\n')
        marker = b'KERUBA-PTHREAD '
        if lines[-1].startswith(marker):
            raise ValueError(f'unterminated {label} marker')
        observed = [line.removesuffix(b'\r') for line in lines if line.startswith(marker)]
        offset = 0
        for case in cases:
            name, *steps = table[case]
            prefix = f'KERUBA-PTHREAD {case} '
            expected = [f'{prefix}BEGIN {name}']
            expected.extend(f'{prefix}STEP {i:02d} {step}' for i, step in enumerate(steps, 1))
            expected.append(f'{prefix}PASS {name}')
            end = offset + len(expected)
            if observed[offset:end] != [line.encode('ascii') for line in expected]:
                raise ValueError(f'case {case} did not emit the expected {label} observations')
            offset = end
        if offset != len(observed):
            raise ValueError(f'unexpected {label} markers')

    def main(argv=None):
        cli = argparse.ArgumentParser(description=description)
        cli.add_argument('serial', type=Path, nargs='+', help='saved serial or native output')
        cli.add_argument('--cases', nargs='+', choices=table, default=tuple(table))
        args = cli.parse_args(argv)
        for path in args.serial:
            try:
                payload(path.read_bytes(), args.cases)
            except (OSError, ValueError) as exc:
                cli.exit(1, f'{path}: {exc}\n')
            unit = 'case' if len(args.cases) == 1 else 'cases'
            print(f'{path}: verified {len(args.cases)} {label} {unit}')
        return 0

    return payload, main
