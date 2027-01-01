#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the exact numbered futex argument observations in saved output."""

from pathlib import Path
import runpy

CASES = {
    '01': ('mismatched-words',
           'both waits returned EAGAIN for a mismatched word without a timeout',
           'both waits returned EAGAIN for a mismatched word with an expired timeout'),
    '02': ('malformed-timeouts',
           'both waits returned EINVAL for malformed timeouts before comparing the word',
           'both waits returned EINVAL before reading an inaccessible word and EFAULT with a valid timeout'),
    '03': ('inaccessible-timeout',
           'both waits returned EFAULT for an inaccessible timeout before comparing the word',
           'an inaccessible timeout returned EFAULT before alignment and mask checks'),
    '04': ('mask-and-alignment',
           'both waits returned EINVAL for an unaligned futex word with a valid timeout',
           'a zero wait mask returned EINVAL before the mismatched word could return EAGAIN'),
    '05': ('timeouts-expire',
           'a zero relative timeout returned ETIMEDOUT for a matching word',
           'a relative wait returned ETIMEDOUT after at least the requested delay',
           'past absolute monotonic and realtime deadlines returned ETIMEDOUT'),
    '06': ('wake-ignores-timeout',
           'both wakes returned zero with inaccessible unused fourth and fifth arguments'),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'futex argument')


if __name__ == '__main__':
    raise SystemExit(main())
