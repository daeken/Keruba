#!/usr/bin/env python3
"""Verify edit admission, EOF preservation, and the ext4 page-copy ranges."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/ext4/range/window.rs")
PROOF = Path("verification/ext4-window/proof.rs")
MUTATIONS = (
    (SOURCE, "reject edits ending exactly at the limit",
     "len > limit - offset", "len >= limit - offset"),
    (SOURCE, "use the write offset for an empty truncate edit",
     "return Some(0..0)", "return Some(offset..offset)"),
    (SOURCE, "use a one-byte-short page stride",
     "logical as u64 * PAGE_BYTES", "logical as u64 * (PAGE_BYTES - 1)"),
    (SOURCE, "preserve stale data in an uninitialized page",
     "!initialized || prefix <= page", "prefix <= page"),
    (SOURCE, "lose the final byte before the EOF prefix",
     "let len = prefix - page", "let len = prefix - page - 1"),
    (SOURCE, "allow empty or touching intervals to produce a copy",
     "if start >= end", "if start > end"),
    (SOURCE, "clip to the greater of the two interval ends",
     "if bytes.end < page_end", "if bytes.end > page_end"),
    (SOURCE, "take the source start relative to the page",
     "source: (start - bytes.start)", "source: (start - page)"),
)

if __name__ == "__main__":
    verify(
        SOURCE, PROOF, MUTATIONS, "ext4::range::", 10,
        profile=("--features", "disk", "--lib"),
    )
