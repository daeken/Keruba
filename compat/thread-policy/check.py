#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check Linux thread-policy queries and updates from Ubuntu's glibc."""

from pathlib import Path
import runpy

CASES = {
    '01': ('policy-other',
           'glibc and raw queries reported SCHED_OTHER with priority zero for both threads',
           "raising the sibling's nice value preserved priority zero and SCHED_OTHER",
           'priority zero could be set and nonzero priority was rejected',
           'policy queries and updates rejected the retired TID',
           'explicit SCHED_OTHER pthread creation used priority zero'),
    '02': ('policy-arguments',
           'priority ranges and invalid policy numbers matched Linux',
           'argument validation and TID lookup used Linux error ordering',
           'unaligned sched_param occupied exactly four bytes'),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'scheduling policy')


if __name__ == '__main__':
    raise SystemExit(main())
