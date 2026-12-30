#!/usr/bin/env python3
"""Verify the extent record length codec shared with ext4."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/ext4/extents/length.rs")
PROOF = Path("verification/ext4-length/proof.rs")
MUTATIONS = (
    (SOURCE, "allow a 32768-block unwritten extent",
     "if unwritten { UNWRITTEN_BIAS - 1 }", "if unwritten { UNWRITTEN_BIAS }"),
    (SOURCE, "split initialized extents one block early",
     "else { UNWRITTEN_BIAS }", "else { UNWRITTEN_BIAS - 1 }"),
    (SOURCE, "encode unwritten lengths with an off-by-one bias",
     "UNWRITTEN_BIAS + len", "UNWRITTEN_BIAS - 1 + len"),
    (SOURCE, "treat raw 32768 as an unwritten extent",
     "raw <= UNWRITTEN_BIAS", "raw < UNWRITTEN_BIAS"),
    (SOURCE, "decode zero as a valid length",
     "if raw == 0", "if raw == 1"),
    (SOURCE, "decode unwritten lengths with an off-by-one bias",
     "raw - UNWRITTEN_BIAS", "raw - (UNWRITTEN_BIAS - 1)"),
)

if __name__ == "__main__":
    verify(
        SOURCE, PROOF, MUTATIONS, "ext4::extents::", 3,
        profile=("--features", "disk", "--lib"),
    )
