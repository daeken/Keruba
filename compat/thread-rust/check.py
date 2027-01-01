#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the data and per-worker cleanup from a scoped Rust workload."""

from pathlib import Path
import runpy


def checksum():
    total = 0
    for batch in range(3):
        for worker in range(3):
            for round_number in range(4):
                base = 977 * batch + 179 * worker + 31 * round_number
                for offset in range(0, 64 * 67, 67):
                    x = (base + offset) % 4093
                    total += x * (x + 17) + 31
    return total


CASES = {
    '01': ('rust-scoped', f'rust-scoped batches=3 workers=3 rounds=4 full=9 tls=9 checksum={checksum()}'),
}
markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'scoped Rust')


if __name__ == '__main__':
    raise SystemExit(main())
