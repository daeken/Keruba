#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check glibc pthread CPU niceness observations in saved output."""
from pathlib import Path
import runpy

CASES = {
    '01': ('nice-threads',
           'a directed CPU niceness change preserved the live sibling and leader values',
           'both process group selectors returned the best niceness from a nonleader',
           "pthread creation inherited the creator's niceness from the leader and a nonleader",
           'both runnable workers completed fixed CPU work with distinct nice values'),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'CPU niceness')


if __name__ == '__main__':
    raise SystemExit(main())
