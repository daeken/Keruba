#!/usr/bin/env python3
"""Verify the geometry and bitmap ranges shared with ext4 group handling."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/ext4/groups/geometry.rs")
PROOF = Path("verification/ext4-groups/proof.rs")
MUTATIONS = (
    (SOURCE, "accept fewer than 2048 blocks", "blocks < MIN_BLOCKS",
     "blocks < MIN_BLOCKS - 1"),
    (SOURCE, "keep the four-group geometry ceiling", "const MAX_GROUPS: usize = 512;",
     "const MAX_GROUPS: usize = 4;"),
    (SOURCE, "allow a 513th group", "const MAX_GROUPS: usize = 512;",
     "const MAX_GROUPS: usize = 513;"),
    (SOURCE, "restore an independent inode ceiling", "inodes < MIN_INODES || inodes != expected",
     "inodes < MIN_INODES || inodes > 131072 || inodes != expected"),
    (SOURCE, "accept a block group width that splits a byte", " || per_group % 8 != 0", ""),
    (SOURCE, "accept a partial inode table block per group", " || ipg % 16 != 0", ""),
    (SOURCE, "reject an exactly full 512th group", "blocks > (MAX_GROUPS as u32) * per_group",
     "blocks >= (MAX_GROUPS as u32) * per_group"),
    (SOURCE, "assign the last block of a group to the next group", "let group = (bit / width) as usize;",
     "let group = ((bit + 1) / width) as usize;"),
    (SOURCE, "discard the final group", "group_at(blocks - 1, per_group) + 1",
     "group_at(blocks - 1, per_group)"),
    (SOURCE, "ignore an inconsistent inode total", " || inodes != expected", ""),
    (SOURCE, "extend the short final group past the volume", "if next < self.blocks { next } else { self.blocks }", "next"),
    (SOURCE, "alias every bitmap slot to the start", "let start = group_offset(bytes, n);",
     "let start = group_offset(bytes, 0);"),
    (SOURCE, "drop the last descriptor block", "(groups - 1) / 64 + 1", "(groups - 1) / 64"),
    (SOURCE, "alias descriptor slots to the same block", "(group / 64, group % 64)", "(0, group % 64)"),
    (SOURCE, "treat inode numbers as zero-based", "let bit = ino - 1;", "let bit = ino;"),
)

if __name__ == "__main__":
    verify(
        SOURCE, PROOF, MUTATIONS, "ext4::groups::geometry::tests::", 5,
        profile=("--features", "disk", "--lib"),
    )
