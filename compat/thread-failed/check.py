#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the exact failed exec observations in saved serial or native output."""

from pathlib import Path
import runpy

CASES = {
    '01': ('worker-missing-exec',
           'nonleader exec returned ENOENT with its original process and thread IDs',
           'the original leader woke from its moved futex queue and joined the caller'),
    '02': ('leader-missing-exec',
           'leader exec returned ENOENT with its original identity and mapping',
           'a new pthread joined and the parked sibling resumed through the same mapping'),
    '03': ('malformed-exec',
           'malformed exec returned ENOEXEC and kept the worker TLS, signal mask and pending signal',
           'the leader retained its separate TLS and signal mask and the caught disposition'),
    '04': ('failed-exec-pipe',
           'nonleader exec returned ENOENT and both pipe writers kept their descriptor flags',
           'the leader read both bytes and saw EOF after closing the last writer'),
    '05': ('failed-then-successful-exec',
           'nonleader exec returned ENOENT before retrying with a valid executable',
           'the replacement became leader, read the inherited byte and saw its close-on-exec writer close'),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'failed exec')


if __name__ == '__main__':
    raise SystemExit(main())
