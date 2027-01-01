#!/usr/bin/env python3
"""Verify the linked resource entry transitions and exercise the host pool."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/resources/lifetime.rs")
DETACH = Path("kernel/linux/src/resources/detach.rs")
OWNERS = Path("kernel/linux/src/resources/owners.rs")
MEMBERS = Path("kernel/linux/src/process/members.rs")
PROOF = Path("verification/resource-lifetime/proof.rs")
OWNER_MUTATIONS = (
    (OWNERS, "select a file slot for a VM", "self.mm.slot", "self.fd_table.slot"),
    (OWNERS, "use a file generation for a VM", "self.mm.generation", "self.fd_table.generation"),
    (OWNERS, "select a VM slot for a file table", "self.fd_table.slot", "self.mm.slot"),
    (OWNERS, "use a VM generation for a file table", "self.fd_table.generation", "self.mm.generation"),
    (OWNERS, "accept an out-of-range task", "if i >= TASKS", "if i > TASKS"),
    (OWNERS, "read the leader instead of the selected task", "tasks[i].owner_key()", "tasks[0].owner_key()"),
    (OWNERS, "accept an out-of-range resource", "if slot >= TASKS", "if slot > TASKS"),
    (OWNERS, "read the wrong resource", "&pool.entries[slot]", "&pool.entries[0]"),
    (OWNERS, "scan another resource", "entry.accounts_for(slot, tasks)", "entry.accounts_for(0, tasks)"),
    (OWNERS, "trust a stored count alone", " || !entry.accounts_for(slot, tasks)", ""),
    (OWNERS, "report a sole owner unconditionally", "Some(entry.refs)", "Some(1)"),
)
DETACH_MUTATIONS = (
    (DETACH, "accept a remote thread", " || context.is_none()", ""),
    (DETACH, "skip the VM slot bound", "mm.slot >= TASKS || ", ""),
    (DETACH, "skip the descriptor slot bound", " || fds.slot >= TASKS", ""),
    (DETACH, "ignore a stale VM key", "|| !spaces.entries[mm.slot].live_key(mm.generation)", ""),
    (DETACH, "ignore a stale file table", "|| !tables.entries[fds.slot].live_key(fds.generation)", ""),
    (DETACH, "retire the leader instead", "members.retire(slot)?", "members.retire(0)?"),
    (DETACH, "release the wrong VM slot", "spaces.entries[mm.slot].release", "spaces.entries[0].release"),
    (DETACH, "release the wrong file slot", "tables.entries[fds.slot].release", "tables.entries[0].release"),
    (DETACH, "forget to clear the registers", "*context = None;", ""),
    (DETACH, "clear a refused thread", "return None;", "*context = None; return None;"),
    (DETACH, "forget the membership change", "*members = remaining;", ""),
    (DETACH, "keep the old VM key", "*mm = Key::NONE;", ""),
    (DETACH, "keep the old descriptor key", "*fds = Key::NONE;", ""),
    (DETACH, "use another vacant index", "slot: TASKS,", "slot: 0,"),
    (DETACH, "lose a final VM", "Detached { vm, files,", "Detached { vm: None, files,"),
    (DETACH, "lose a final file table", "Detached { vm, files,", "Detached { vm, files: None,"),
    (DETACH, "confuse a process with a file table",
     "Some(Detached { vm, files, last_thread: remaining.is_empty() })",
     "Some(Detached { last_thread: files.is_some(), vm, files })"),
    (DETACH, "confuse a process with a VM", "Some(Detached { vm, files, last_thread: remaining.is_empty() })",
     "Some(Detached { last_thread: vm.is_some(), vm, files })"),
)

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
    check = "resources::tests::"
    extras = (OWNERS, DETACH, MEMBERS)
    table_mutations = OWNER_MUTATIONS + DETACH_MUTATIONS
    verify(SOURCE, PROOF, table_mutations + MUTATIONS, check, 10, extra_sources=extras,
           extra_filters=("process::tests::limits::", "scheduler::worker_tests::",
                          "process::tests::anonymous::clear_tid_", "system::local::tests::"))
    # The entry theorems are generic over the slot count. The composition
    # indexes the actual fixed-size pools, so exercise both table widths.
    verify(SOURCE, PROOF, table_mutations, check, 10, cfg="server_root",
           profile=("--features", "image,server-root", "--bin", "keruba-linux"),
           extra_sources=extras)
