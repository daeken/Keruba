#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check ordered typed futex observations in saved serial or native output."""

from pathlib import Path
import runpy

CASES = {
    '01': ('futex2-private',
           'disjoint masks left both private waiters queued',
           "typed and legacy wakes released each other's matching waiter"),
    '02': ('futex2-shared',
           'a private wake left the shared waiter on its backing offset',
           'the shared typed wake crossed aliases and the waiter saw the published word'),
    '03': ('futex2-requeue',
           'a changed source value made typed requeue return EAGAIN',
           'typed requeue woke one waiter and moved the other with its original mask'),
    '04': ('futex2-deadlines',
           'a typed wait returned EAGAIN after the expected word had changed',
           'expired absolute monotonic and realtime waits returned ETIMEDOUT'),
    '05': ('futex2-arguments',
           'word widths and timed clock selection matched the 32-bit ABI',
           'both requeue descriptors were checked before comparing the source'),
    '06': ('futex2-signals',
           'both typed waits restarted and rechecked the original word',
           'without restart both waits returned EINTR and both queues were empty'),
}

root = next(parent for parent in Path(__file__).resolve().parents
            if (parent / 'compat/threads/markers.py').is_file())
markers = runpy.run_path(str(root / 'compat/threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'typed futex')


if __name__ == '__main__':
    raise SystemExit(main())
