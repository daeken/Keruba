#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check ordered FUTEX_WAKE_OP observations in saved serial or native output."""

from pathlib import Path
import runpy

CASES = {
    '01': ('wake-op-arithmetic',
           'SET and ADD accepted signed operands and arithmetic wrapped at 32 bits',
           'OR AND-NOT and XOR updated the second word',
           'the shifted operand selected bit nine and the first word was unchanged'),
    '02': ('wake-op-two-queues',
           'a false comparison woke the first queue and left the second waiter queued',
           'a true comparison used the old signed word and woke both queues',
           'a negative comparison operand was sign-extended'),
    '03': ('wake-op-same-queue',
           'private wake-op counted two waiters on one address',
           'shared wake-op counted two waiters through aliases of one offset'),
    '04': ('wake-op-order',
           'an unknown arithmetic operation left the second word intact',
           'an unknown comparison left the completed update visible',
           'both waiters remained for a successful wake with zero limits'),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'futex wake-op')


if __name__ == '__main__':
    raise SystemExit(main())
