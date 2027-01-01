#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check exact glibc fork and pthread_atfork observations in saved output."""
from pathlib import Path
import runpy

CASES = {
    '01': ('atfork-order',
           'prepare ran in reverse registration order and parent and child handlers ran in registration order'),
    '02': ('atfork-mutex',
           "prepare acquired the live peer's released mutex and the child handler saw the committed value",
           'the parent handler released the mutex for reuse'),
    '03': ('atfork-snapshot',
           "the child saw the prepare value and its write stayed private from the parent's value",
           'parent and child both saw writes through the inherited file descriptor'),
    '04': ('atfork-worker-exec',
           "atfork callbacks observed the forking worker's TLS with the leader still live",
           'the child exec used fresh TLS and sent its report through the inherited pipe'),
    '05': ('atfork-signals',
           "the child inherited the prepare handler's signal mask with neither pending signal",
           'the parent restored its mask and retained the thread-directed and process-directed pending signals'),
}

for directory in Path(__file__).resolve().parents:
    markers_path = directory / 'compat/threads/markers.py'
    if markers_path.is_file():
        break
else:
    raise FileNotFoundError('compat/threads/markers.py is required in the Keruba checkout')

markers = runpy.run_path(str(markers_path))
payload, main = markers['checker'](__doc__, CASES, 'glibc atfork')


if __name__ == '__main__':
    raise SystemExit(main())
