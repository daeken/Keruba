#!/usr/bin/env python3
"""Verify the linked resource entry transitions and exercise the host pool."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/resources/lifetime.rs")
PROOF = Path("verification/resource-lifetime/proof.rs")
MUTATIONS = (
    (SOURCE, "reuse a slot with one reference", "if self.refs != 0", "if self.refs > 1"),
    (SOURCE, "wrap the generation", "self.generation.checked_add(1)",
     "Some(self.generation.wrapping_add(1))"),
    (SOURCE, "treat a vacant slot as live", "self.generation == generation && self.refs > 0",
     "self.generation == generation"),
    (SOURCE, "look up a stale generation", "if self.generation != generation", "if false"),
    (SOURCE, "count unrelated slots", "if index == slot {", "if index != slot {"),
    (SOURCE, "ignore stale owners", "if generation != self.generation {", "if false {"),
    (SOURCE, "stop after the first owner", "while [i < owners.len()]", "while [i < owners.len() && i == 0]"),
    (SOURCE, "accept unowned references", "count == self.refs &&", "count <= self.refs &&"),
    (SOURCE, "omit the live payload check", "&& self.value.is_some() == (count > 0)", ""),
    (SOURCE, "publish the previous generation", "self.generation = generation;",
     "self.generation = generation - 1;"),
    (SOURCE, "forget the shared reference", "self.refs += 1;", "self.refs += 0;"),
    (SOURCE, "forget the released reference", "self.refs -= 1;", "self.refs -= 0;"),
    (SOURCE, "take the value with one reference left", "if self.refs == 0 {",
     "if self.refs <= 1 {"),
    (SOURCE, "drop the final releaser's value", "\n                    retired\n",
     "\n                    None\n"),
)


if __name__ == "__main__":
    verify(SOURCE, PROOF, MUTATIONS, "resources::tests::", 7)
