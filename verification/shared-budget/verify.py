#!/usr/bin/env python3
"""Check the linked admission decision and exercise the Arm Server alias planner."""
import os
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/shared_budget.rs")
PROOF = Path("verification/shared-budget/proof.rs")
MUTATIONS = (
    (SOURCE, "reject a full cache with all pages resident", "used <= capacity", "used < capacity"),
    (SOURCE, "forget the resident pages", "missing <= capacity - used", "missing <= capacity"),
    (SOURCE, "reject the last free slot", "missing <= capacity", "missing < capacity"),
    (SOURCE, "charge read-only aliases", "!writable || ", ""),
    (SOURCE, "ignore a writable descriptor", "!writable || ", "writable || "),
    (SOURCE, "fail to allow an exact writeback fit", "count <= limit", "count < limit"),
    (SOURCE, "charge only missing writer pages", "count <= limit", "missing <= limit"),
    (SOURCE, "ignore reservations outside the interval", "count <= limit - writers_outside", "count <= limit"),
    (SOURCE, "treat the entire cache as the per-file limit", "count <= limit - writers_outside", "count <= capacity"),
)


if __name__ == "__main__":
    os.environ.pop("KERUBA_X86_TEST", None)
    os.environ.setdefault("RUST_MIN_STACK", str(64 << 20))
    verify(SOURCE, PROOF, MUTATIONS, "memory::shared::", 13,
           profile=("--features", "image,server-root", "--bin", "keruba-linux"))
