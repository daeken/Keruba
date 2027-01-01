#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check exact waitable clone3 observations in saved serial or native output."""
from pathlib import Path
import runpy

CASES = {
    '01': ('clone3-fork',
           'child had its own PID and TID, reported its parent PID and exited 71 after release'),
    '02': ('clone3-pidfd',
           'parent TID matched the child PID and the close-on-exec pidfd reported exit 72'),
    '03': ('clone3-files',
           'private close preserved the parent writer, which sent P before EOF',
           'CLONE_FILES close left the parent writer at EBADF and the reader at EOF'),
    '04': ('clone3-pthread',
           'leader observed ECHILD with __WNOTHREAD and reaped exit 75 with ordinary waitpid'),
    '05': ('clone3-spawn',
           'posix_spawn redirected the exec child, delivered S and reported exit 76'),
    '06': ('clone3-spawn-error',
           'posix_spawn returned EBADF and ECHILD followed, with the parent writer still usable'),
    '07': ('clone3-signals',
           'child reset the caught handler and kept SIG_IGN, parent kept both actions'),
    '08': ('clone3-tid',
           'each TID reached only its own address space and the other word stayed untouched'),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'waitable clone3')


if __name__ == '__main__':
    raise SystemExit(main())
