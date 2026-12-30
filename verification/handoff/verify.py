#!/usr/bin/env python3
"""Verify the linked reservation logic and challenge its executable checks."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from smp_checks import verify

SOURCE = Path("kernel/linux/src/handoff.rs")
PROOF = Path("verification/handoff/proof.rs")
MUTATIONS = (
    (SOURCE, "miss a held slot", "if t.slot == slot {", "if t.slot == slot && i != 2 {"),
    (SOURCE, "share a processor", "ticket.cpu == t.cpu || ", ""),
    (SOURCE, "share a task", " || ticket.task == t.task", ""),
    (SOURCE, "share an address space", "ticket.slot == t.slot || ", ""),
    (SOURCE, "share a principal", " || ticket.principal == t.principal", ""),
    (SOURCE, "assign the dispatcher", " || ticket.cpu == 0", ""),
    (SOURCE, "allow offline CPUs", "ticket.cpu >= count", "ticket.cpu >= CPUS"),
    (SOURCE, "allow generation zero", "ticket.generation == 0 || ", ""),
    (SOURCE, "wrap the sequence", "self.epoch.checked_add(1)?", "self.epoch.wrapping_add(1)"),
    (SOURCE, "ignore receipt CPU", "t.cpu != receipt.cpu || ", ""),
    (SOURCE, "ignore receipt task", " || t.task != receipt.task", ""),
    (SOURCE, "ignore receipt principal", "t.principal != receipt.principal || ", ""),
    (SOURCE, "ignore receipt slot", " || t.slot != receipt.slot", ""),
    (SOURCE, "ignore receipt generation", "t.generation != receipt.generation || ", ""),
    (SOURCE, "replay an old receipt", " || t.epoch != receipt.epoch", ""),
    (SOURCE, "leave the reservation active", "self.active[source] = None;", ""),
)


if __name__ == "__main__":
    verify(SOURCE, PROOF, MUTATIONS, "memory::", 23)
