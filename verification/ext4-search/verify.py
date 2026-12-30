#!/usr/bin/env python3
"""Verify the ext4 allocation bitmap search and update shared with the kernel."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/ext4/free_search.rs")
PROOF = Path("verification/ext4-search/proof.rs")
MUTATIONS = (
    (SOURCE, "skip the last candidate in a scan", "while [block < end]",
     "while [block < end && end - block > 1]"),
    (SOURCE, "reverse the occupied-bit test", "(block % 8)) == 0",
     "(block % 8)) != 0"),
    (SOURCE, "skip the wraparound range", "first_clear(bits, 2, start)",
     "first_clear(bits, start, start)"),
    (SOURCE, "allow the reserved block 1 after wrapping", "first_clear(bits, 2, start)",
     "first_clear(bits, 1, start)"),
    (SOURCE, "set a different bit in the selected byte", "bits[byte] |= 1u8 << (block % 8)",
     "bits[byte] |= 1u8 << ((block + 1) % 8)"),
    (SOURCE, "leave the cursor at the allocated block", "*next = block + 1", "*next = block"),
    (SOURCE, "change the cursor on exhaustion", "return None;", "*next = 2; return None;"),
)

if __name__ == "__main__":
    verify(
        SOURCE, PROOF, MUTATIONS, "ext4::free_search::tests::", 3,
        profile=("--features", "disk", "--lib"),
    )
