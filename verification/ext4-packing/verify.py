#!/usr/bin/env python3
"""Verify the extent positions shared with ext4 cache compaction."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/vfs/disk/cache/packing.rs")
PROOF = Path("verification/ext4-packing/proof.rs")
MUTATIONS = (
    (SOURCE, "rotate an extent which already ends the packed cache",
     "capacity < used - target", "capacity <= used - target"),
    (SOURCE, "skip a rotation with one live byte past the target",
     "capacity < used - target", "capacity < used - target - 1"),
    (SOURCE, "move the prefix which is outside the rotated slice",
     "if start < target {\n                    start",
     "if start < target {\n                    target"),
    (SOURCE, "leave the target at its previous position",
     "                    used - capacity", "                    target"),
    (SOURCE, "leave extents following the target at their old starts",
     "                    start - capacity", "                    start"),
)

if __name__ == "__main__":
    verify(
        SOURCE, PROOF, MUTATIONS, "vfs::disk::cache::", 7,
        profile=("--features", "disk", "--lib"),
    )
