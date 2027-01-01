#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the exact numbered wake observations in saved serial or native output."""

from pathlib import Path
import runpy

REQUEUED = 'private requeue moved one waiter to the protected page and left the source empty'
RELEASED = 'private wake released the moved waiter and the destination became empty'

CASES = {
    '01': ('private-wake-protected',
           'private wake and private bitset wake returned zero on a protected page'),
    '02': ('private-wait-protected',
           'private bitset wait returned EFAULT on a protected page',
           'private bitset wait returned EAGAIN for a mismatched readable word'),
    '03': ('shared-wake-protected',
           'non-private wake and bitset wake returned EFAULT on a protected shared page',
           'both non-private wakes returned zero after restoring page access'),
    '04': ('private-requeue-protected', REQUEUED, RELEASED),
    '05': ('private-bitset-protected', REQUEUED,
           'a disjoint private bitset wake left the moved waiter queued', RELEASED),
    '06': ('private-wake-restored',
           'private wait and wake succeeded after restoring page access'),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'private wake')


if __name__ == '__main__':
    raise SystemExit(main())
