#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the return and re-enrollment behavior of interrupted futex waits."""
from pathlib import Path
import runpy

MOVED = 'one waiter moved off its original word before the signal'
INTERRUPTED = 'the handler ran and the wait returned EINTR without another comparison'
WOKEN = 'one matching wake completed the restarted wait and all queues emptied'

CASES = {
    '01': ('wait-interrupt', MOVED, INTERRUPTED),
    '02': ('wait-recheck', MOVED,
           'the handler ran and the restarted wait saw the new value and returned EAGAIN'),
    '03': ('wait-restart', MOVED, 'the original word acquired a new waiter after the signal', WOKEN),
    '04': ('bitset-restart', MOVED,
           'the restarted wait kept its mask and ignored a disjoint wake', WOKEN),
    '05': ('relative-interrupt', MOVED, INTERRUPTED),
    '06': ('monotonic-interrupt', MOVED, INTERRUPTED),
    '07': ('realtime-interrupt', MOVED, INTERRUPTED),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'futex signal')


if __name__ == '__main__':
    raise SystemExit(main())
