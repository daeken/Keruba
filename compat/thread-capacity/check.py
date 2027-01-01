#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check exact clone3 descriptor capacity observations in saved output."""
from pathlib import Path
import runpy

CASES = {
    '01': ('fork-capacity-outputs',
           'the full table yielded EMFILE, both output words were unchanged and waitpid yielded ECHILD',
           "the parent got a close-on-exec pidfd in the freed slot and reaped exit 73"),
    '02': ('fork-capacity-pipe',
           'both parent writers sent bytes after EMFILE and the reader reached EOF after the last close',
           'the retry put its pidfd in the former writer slot and the child was reaped'),
    '03': ('fork-capacity-lock',
           "a separate process saw the parent's write lock and could not acquire it after EMFILE",
           'the parent still owned the record lock after the recovered child was reaped'),
    '04': ('fork-capacity-pthread',
           'a live pthread completed eight EMFILE and one-slot recovery cycles and reaped every child'),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'fork capacity')


if __name__ == '__main__':
    raise SystemExit(main())
