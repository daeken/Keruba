#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build and compare freestanding anonymous reservation probes on Linux and Keruba."""

from pathlib import Path
import runpy
import sys

HERE = Path(__file__).resolve().parent
PAIRED = runpy.run_path(str(HERE.parent / "blocking/check.py"))
SUITE = PAIRED["Suite"](
    description=__doc__,
    source=HERE / "probe.c",
    schema="keruba-reservations-observation/1",
    prefix=b"RESERVATIONS v1 ",
    cases={
        "reserve_96_mib": 96,
        "adjacent_33": 33,
        "spaced_33": 33,
        "noreplace_conflict_release": 1,
        "activate_subrange_zeroes": 3,
        "hide_restore_preserves": 3,
        "partial_unmap_replace": 1,
        "fork_snapshot_independence": 1,
    },
)


def main(argv=None):
    return PAIRED["main"](argv, suite=SUITE)


if __name__ == "__main__":
    sys.exit(main())
