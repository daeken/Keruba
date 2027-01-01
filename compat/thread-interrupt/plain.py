#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the three timed interrupt controls without the signal restart flag."""

import argparse
from pathlib import Path
import runpy
import subprocess


HERE = Path(__file__).resolve().parent
BUILD = runpy.run_path(str(HERE.parent / 'threads/build.py'))
ROWS = (
    ('relative', 'FUTEX_WAIT_PRIVATE'),
    ('monotonic', 'FUTEX_WAIT_BITSET_PRIVATE'),
    ('realtime', 'FUTEX_WAIT_BITSET_PRIVATE | FUTEX_CLOCK_REALTIME'),
)


def control(source):
    # The original seven-case source must keep building the archived disk.
    # Supply a new table to the very same worker, requeue and signal driver.
    header = 'static const struct test cases[] = {\n'
    before, start, tail = source.partition(header)
    cases, end, after = tail.partition('\n};\n')
    rows = []
    for name, operation in ROWS:
        original = f'    {{ "{name}-interrupt", {operation}, SA_RESTART, 1, EINTR }},'
        if not (start and end and cases.splitlines().count(original) == 1):
            raise ValueError(f'missing unique timed case for {name}')
        rows.append(f'    {{ "{name}-plain", {operation}, 0, 1, EINTR }},')
    return before + start + '\n'.join(rows) + end + after


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path, help='new fixture directory')
    parser.add_argument('--toolchains', type=Path, default=BUILD['DEFAULT_CACHE'])
    args = parser.parse_args()
    try:
        source = control((HERE / 'pthread.c').read_text())
        directory = args.output.expanduser().resolve()
        directory.mkdir(parents=True, mode=0o700)
        probe = directory / 'plain.c'
        probe.write_text(source)
        for arch in BUILD['CONTAINERS']:
            BUILD['build'](arch, args.toolchains.expanduser(), directory, probe)
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Cannot build deadline controls. {exc}\n')


if __name__ == '__main__':
    main()
