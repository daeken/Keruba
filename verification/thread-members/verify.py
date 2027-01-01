#!/usr/bin/env python3
"""Check the linked thread membership word, process transitions and native tests."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/process/members.rs")
PROOF = Path("verification/thread-members/proof.rs")
MUTATIONS = (
    (SOURCE, "start with a stale leader", "Self { bits: 0 }", "Self { bits: 1 }"),
    (SOURCE, "report the last occupied slot as empty", "self.bits == 0\n", "self.bits <= 1\n"),
    (SOURCE, "admit a duplicate join", "if self.bits & bit != 0 {", "if false {"),
    (SOURCE, "drop prior owners on join", "bits: self.bits | bit", "bits: bit"),
    (SOURCE, "retire an absent member", "if self.bits & bit == 0 {", "if false {"),
    (SOURCE, "retire the other members", "bits: self.bits & !bit", "bits: self.bits & bit"),
    (SOURCE, "accept a different sole owner", "slot < 32 && self.bits == 1u32 << slot",
     "slot < 32 && self.bits == 1u32"),
    (SOURCE, "exclude slot 31", "slot < 32 && self.bits == 1u32 << slot",
     "slot < 31 && self.bits == 1u32 << slot"),
    (SOURCE, "promote before sibling retirement", "if !self.sole(survivor) {", "if false {"),
    (SOURCE, "leave a survivor in its old slot", "Self::vacant().join(leader)",
     "Self::vacant().join(survivor)"),
    (SOURCE, "retain the survivor after moving", "Self::vacant().join(leader)", "self.join(leader)"),
    (SOURCE, "reject a full table", "if active.len() > 32 {", "if active.len() >= 32 {"),
    (SOURCE, "skip the high bit during comparison", "while [i < 32]", "while [i < 31]"),
    (SOURCE, "ignore owners outside the table", "while [i < 32]", "while [i < active.len()]"),
    (SOURCE, "accept a mismatched owner", "if owned != (i < active.len() && active[i]) {",
     "if false {"),
    (SOURCE, "reject exact ownership", "{ true }", "{ false }"),
    (SOURCE, "cancel an unrelated waiter", "if active[i] {", "if !active[i] {"),
    (SOURCE, "cancel the first slot every time", "ops.cancel_wait(i);", "ops.cancel_wait(0);"),
    (SOURCE, "omit one cancellation", "ops.cancel_wait(i);", "if i > 0 { ops.cancel_wait(i); }"),
    (SOURCE, "cancel a slot twice", "ops.cancel_wait(i);", "ops.cancel_wait(i); ops.cancel_wait(i);"),
    (SOURCE, "skip the initial owner check", " || !self.matches(active) {", " {"),
    (SOURCE, "admit an inactive caller", " || !active[survivor] ||", " ||"),
    (SOURCE, "retire before wait cancellation", "Self::cancel_group(ops, active);", ""),
    (SOURCE, "retire the caller too", "if i != survivor && active[i] {", "if active[i] {"),
    (SOURCE, "leave the old leader live", "if i != survivor && active[i] {",
     "if i > 0 && i != survivor && active[i] {"),
    (SOURCE, "retire the wrong slot", "ops.retire_sibling(i, live);", "ops.retire_sibling(survivor, live);"),
    (SOURCE, "send the old member word", "ops.retire_sibling(i, live);", "ops.retire_sibling(i, self);"),
    (SOURCE, "skip the actual cleanup call", "ops.retire_sibling(i, live);", ""),
    (SOURCE, "return the original membership", "Some(live)", "Some(self)"),
)


if __name__ == "__main__":
    verify(SOURCE, PROOF, MUTATIONS, "process::", 58)
