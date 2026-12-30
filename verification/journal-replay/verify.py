#!/usr/bin/env python3
"""Verify the per-home-block update decisions shared with JBD2 replay."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/ext4/journal/recovery/locations.rs")
PROOF = Path("verification/journal-replay/proof.rs")
MUTATIONS = (
    (SOURCE, "overwrite a same-transaction revoke with a descriptor",
     "if *pending != REVOKED", "if *pending <= u16::MAX"),
    (SOURCE, "store the opposite escape flag",
     "offset | if escaped", "offset | if !escaped"),
    (SOURCE, "forget the pending revoke",
     "*pending = REVOKED;", "*pending = 0;"),
    (SOURCE, "clear an overlay entry when the transaction has no update",
     "0 => return,", "0 => *committed = 0,"),
    (SOURCE, "keep a committed overlay entry after its revoke",
     "REVOKED => *committed = 0,", "REVOKED => {},"),
    (SOURCE, "retain a pending slot after its commit",
     "*pending = 0;", "*pending = REVOKED;"),
    (SOURCE, "include the escape flag in the decoded offset",
     "Some((location & !ESCAPED,", "Some((location,"),
)

if __name__ == "__main__":
    verify(
        SOURCE, PROOF, MUTATIONS, "ext4::journal::recovery::", 4,
        profile=("--features", "disk", "--lib"),
    )
