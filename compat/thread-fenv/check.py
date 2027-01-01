#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check floating-point inheritance, per-thread rounding and signal return."""

from pathlib import Path
import runpy

CASES = {
    '01': ('fenv',
           'both workers inherited the creation environment',
           'three modes and two flag states survived eight rounds',
           'sixteen directed signals returned to the original modes'),
}
markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'thread environment')


if __name__ == '__main__':
    raise SystemExit(main())
