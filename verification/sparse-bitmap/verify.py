#!/usr/bin/env python3
"""Verify linked anonymous reservations and exercise the kernel bitmap."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/sparse/bitmap.rs")
PROOF = Path("verification/sparse-bitmap/proof.rs")
LOOKUP_GUARD = (
    "if va < START || va >= END {\n"
    "                    return false;\n"
    "                }\n"
    "                let (word, mask)"
)
REMOVE_RETURN = "return false;\n                }\n                $facts!(remember before"
MUTATIONS = (
    (SOURCE, "use a double-sized page", "(va - START) / PAGE_BYTES",
     "(va - START) / (2 * PAGE_BYTES)"),
    (SOURCE, "select the next word", "(index / 64, 1u64", "(index / 64 + 1, 1u64"),
    (SOURCE, "omit the top bit of each word", "(index % 64) as u32",
     "(index % 63) as u32"),
    (SOURCE, "exclude the arena's first address from lookup", LOOKUP_GUARD,
     LOOKUP_GUARD.replace("va < START", "va <= START")),
    (SOURCE, "report occupancy outside the arena when removing",
     REMOVE_RETURN, REMOVE_RETURN.replace("false", "true")),
    (SOURCE, "edit the bitmap when removing an out-of-range address",
     REMOVE_RETURN, "bitmap[0] = 0;\n                    " + REMOVE_RETURN),
    (SOURCE, "invert lookup", "                value & mask != 0\n",
     "                value & mask == 0\n"),
    (SOURCE, "clear neighboring bits on insertion", "bitmap[word] = value | mask;",
     "bitmap[word] = mask;"),
    (SOURCE, "clear the entire word on removal", "bitmap[word] = value & !mask;",
     "bitmap[word] = 0;"),
    (SOURCE, "invert the reported previous occupancy", "let occupied = value & mask != 0;",
     "let occupied = value & mask == 0;"),
)


if __name__ == "__main__":
    verify(SOURCE, PROOF, MUTATIONS, "memory::sparse::tests::", 4)
