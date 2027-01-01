#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the native glibc CPU interval timer observations."""

from pathlib import Path
import runpy

DELIVERY = (
    'the one-shot timer stayed armed while the threads slept',
    'sibling CPU work delivered the one-shot signal and cleared the timer',
    'the periodic timer delivered twice without rearming',
    'the armer disarmed the periodic timer and both threads observed zero',
)
CASES = {
    '01': ('itimer-virtual', *DELIVERY),
    '02': ('itimer-prof', *DELIVERY),
    '03': ('itimer-fork',
           'the leader queried both timers armed by its sibling',
           'the fork child inherited neither timer and the parent kept both',
           'both threads observed each timer disarm independently'),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'CPU interval timer')


if __name__ == '__main__':
    raise SystemExit(main())
