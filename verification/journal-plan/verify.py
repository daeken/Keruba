#!/usr/bin/env python3
"""Verify the JBD2 placement arithmetic shared with the journal writer."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/ext4/journal/plan.rs")
PROOF = Path("verification/journal-plan/proof.rs")
MUTATIONS = (
    (SOURCE, "accept a log shorter than 1024 blocks", "log_blocks < MIN_LOG_BLOCKS",
     "log_blocks < MIN_LOG_BLOCKS - 1"),
    (SOURCE, "accept a log larger than 32768 blocks", "log_blocks > MAX_LOG_BLOCKS",
     "log_blocks > MAX_LOG_BLOCKS + 1"),
    (SOURCE, "omit the first tag's UUID space", "- RECORD_HEADER - UUID_BYTES - TRAILER_BYTES",
     "- RECORD_HEADER - TRAILER_BYTES"),
    (SOURCE, "round the descriptor count down", "(tags + per_batch - 1) / per_batch",
     "tags / per_batch"),
    (SOURCE, "forget the zero terminator", "tags + descriptors + 3", "tags + descriptors + 2"),
    (SOURCE, "refuse an exact fit", "footprint > log_blocks", "footprint >= log_blocks"),
    (SOURCE, "place the commit on the terminator", "commit: footprint - 2", "commit: footprint - 1"),
    (SOURCE, "allow one additional batch", "index >= layout.descriptors as usize",
     "index > layout.descriptors as usize"),
    (SOURCE, "ignore preceding descriptor blocks", "descriptor: 1 + index + first",
     "descriptor: 1 + first"),
    (SOURCE, "skip the UUID in later tag offsets", "else { UUID_BYTES }", "else { 0 }"),
    (SOURCE, "place the first payload on the descriptor", "block: batch.descriptor + 1 + index as u32",
     "block: batch.descriptor + index as u32"),
    (SOURCE, "lose the final tag marker", "last: index + 1 == batch.tags as usize", "last: false"),
)

if __name__ == "__main__":
    verify(
        SOURCE, PROOF, MUTATIONS, "ext4::journal::plan::tests::", 3,
        profile=("--features", "disk", "--lib"),
    )
