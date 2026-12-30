#!/usr/bin/env python3
"""Check the ext4 directory record transitions shared with the kernel."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/vfs/disk/record.rs")
PROOF = Path("verification/ext4-record/proof.rs")
MUTATIONS = (
    (SOURCE, "omit a byte of the name", "len < 8 + count", "len < 7 + count"),
    (SOURCE, "accept unaligned records", " || len % 4 != 0", ""),
    (SOURCE, "allow a record past the payload", "len > limit - at", "len > limit"),
    (SOURCE, "stop at the previous record", "Some(at + len)", "Some(at)"),
    (SOURCE, "round down a name", "(count + 11) / 4", "(count + 10) / 4"),
    (SOURCE, "waste the final exact fit", "at + need <= limit", "at + need < limit"),
    (SOURCE, "overwrite the checksum tail", "at + need <= limit", "at + need <= 4096"),
)

if __name__ == "__main__":
    verify(SOURCE, PROOF, MUTATIONS, "vfs::disk::", 16, profile=("--features", "disk", "--lib"))
