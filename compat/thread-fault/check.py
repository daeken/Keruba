#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check synchronous signal delivery after a sibling changes page permissions."""

from pathlib import Path
import runpy

STEPS = (
    'the accessing thread caught SIGSEGV at the protected byte',
    'the mapped page reported SEGV_ACCERR and the worker restored its signal mask',
    'the leader kept its own signal state and recovered the original byte',
)
CASES = {
    '01': ('fault-readonly', *STEPS),
    '02': ('fault-none', *STEPS),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'memory fault')


if __name__ == '__main__':
    raise SystemExit(main())
