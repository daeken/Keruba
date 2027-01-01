#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the exact waitable CLONE_FILES observations in saved serial or native output."""

from pathlib import Path
import runpy

CASES = {
    '01': ('fdshare-table',
           'live child had a private VM and shared its descriptor flags, dup and close with the parent',
           "child saw the parent's flag change, wrote C and closed the shared writer before exit"),
    '02': ('fdshare-limits',
           'parent lowered RLIMIT_NOFILE, child kept its limit and installed high descriptors with dup2 and fcntl',
           'parent used and closed both high descriptors despite its own lower limit'),
    '03': ('fdshare-unshare',
           "unshare kept the child's close and FD_CLOEXEC private while O_NONBLOCK remained shared",
           "close_range with CLOSE_RANGE_UNSHARE closed only the child's writer and left the parent able to write"),
    '04': ('fdshare-exec',
           'exec closed the marked writer in the replacement and both parent descriptors stayed open',
           'parent exchanged data on its pipe after the replacement closed its surviving reader'),
    '05': ('fdshare-exec-failure',
           'exec returned ENOEXEC and left the marked writer usable in the child',
           "parent saw the child's flag change and the child saw the parent's close"),
    '06': ('fdshare-lifetime',
           "parent observed the CLONE_VM child's memory and descriptor flag changes while the child was live",
           'child retained the writer after parent exit, wrote W and released the last writer on exit'),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'waitable CLONE_FILES')


if __name__ == '__main__':
    raise SystemExit(main())
