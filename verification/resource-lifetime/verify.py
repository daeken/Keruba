#!/usr/bin/env python3
"""Verify the linked resource entry transitions and exercise the host pool."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/resources/lifetime.rs")
EXEC = Path("kernel/linux/src/resources/exec.rs")
FILES = Path("kernel/linux/src/resources/files.rs")
BIND = Path("kernel/linux/src/fd/record_owner.rs")
DETACH = Path("kernel/linux/src/resources/detach.rs")
OWNERS = Path("kernel/linux/src/resources/owners.rs")
MEMBERS = Path("kernel/linux/src/process/members.rs")
PROOF = Path("verification/resource-lifetime/proof.rs")
EXEC_MUTATIONS = (
    (EXEC, "accept a task beyond the table", "i >= TASKS || ", ""),
    (EXEC, "replace a remote context", "tasks[i].context.is_none() || ", ""),
    (EXEC, "accept a missing prepared image", " || image.is_none()", ""),
    (EXEC, "consume an image on refusal", "if !can_split(spaces, tasks, i, &fresh) {",
     "if !can_split(spaces, tasks, i, &fresh) { image.take();"),
    (EXEC, "change VM without permission to split", "if !can_split(spaces, tasks, i, &fresh)", "if false"),
    (EXEC, "take the source slot from task zero", "let slot = tasks[i].mm.slot;", "let slot = tasks[0].mm.slot;"),
    (EXEC, "use the generation of task zero", "let generation = tasks[i].mm.generation;",
     "let generation = tasks[0].mm.generation;"),
    (EXEC, "publish into the old slot", "spaces.entries[fresh.slot].put", "spaces.entries[slot].put"),
    (EXEC, "update a peer instead", "let task = &mut tasks[i];", "let task = &mut tasks[0];"),
    (EXEC, "leave the task on its old VM", "task.mm = fresh;", ""),
    (EXEC, "keep the old registers", "task.context = Some(context);", ""),
    (EXEC, "drop a descriptor table key", "task.mm = fresh;", "task.mm = fresh; task.fd_table = Key::NONE;"),
    (EXEC, "leak the old VM reference", "let released = spaces.entries[slot].release(generation);",
     "let released: Option<Vm> = None;"),
)
BIND_MUTATIONS = (
    (BIND, "bind generation zero", "key.1 == 0 || ", ""),
    (BIND, "rebind an attached table", " || self.record_owner.is_some()", ""),
    (BIND, "ignore a successful binding", "self.record_owner = Some(key);", ""),
    (BIND, "bind the wrong record lock slot", "Some(key);", "Some((0, key.1));"),
    (BIND, "lose a generation during binding", "Some(key);", "Some((key.0, 1));"),
    (BIND, "clear the lock owner on refusal", "return false;", "self.record_owner = None; return false;"),
)
FILE_MUTATIONS = (
    (FILES, "split beyond the task array", "i >= TASKS || ", ""),
    (FILES, "split a table for an absent context", "tasks[i].context.is_none() || ", ""),
    (FILES, "split without a prepared copy", " || copy.is_none()", ""),
    (FILES, "consume the copy on refusal", "if !can_split(tables, tasks, i, &fresh) {",
     "if !can_split(tables, tasks, i, &fresh) { copy.take();"),
    (FILES, "move a descriptor table owner without permission", "if !can_split(tables, tasks, i, &fresh)",
     "if false"),
    (FILES, "accept an already bound descriptor table",
     "if !copy.as_mut().unwrap().try_bind_record_owner((fresh.slot, fresh.generation))", "if false"),
    (FILES, "bind the old slot to the new table", "(fresh.slot, fresh.generation)) {",
     "(tasks[i].fd_table.slot, fresh.generation)) {"),
    (FILES, "bind the old generation to the new table", "(fresh.slot, fresh.generation)) {",
     "(fresh.slot, tasks[i].fd_table.generation)) {"),
    (FILES, "select the first descriptor slot", "let slot = tasks[i].fd_table.slot;",
     "let slot = tasks[0].fd_table.slot;"),
    (FILES, "select the first descriptor generation", "let generation = tasks[i].fd_table.generation;",
     "let generation = tasks[0].fd_table.generation;"),
    (FILES, "publish over the old table", "tables.entries[fresh.slot].put", "tables.entries[slot].put"),
    (FILES, "leave the caller on the old table", "tasks[i].fd_table = fresh;", ""),
    (FILES, "move another table owner instead", "tasks[i].fd_table = fresh;", "tasks[0].fd_table = fresh;"),
    (FILES, "drop the VM on descriptor split", "tasks[i].fd_table = fresh;",
     "tasks[i].fd_table = fresh; tasks[i].mm = Key::NONE;"),
    (FILES, "drop the continuation on descriptor split", "tasks[i].fd_table = fresh;",
     "tasks[i].fd_table = fresh; tasks[i].context = None;"),
    (FILES, "leak an old table reference", "let released = tables.entries[slot].release(generation);",
     "let released: Option<Fds> = None;"),
)
SPLIT_MUTATIONS = (
    (OWNERS, "accept an out-of-range destination", "if fresh.slot >= TASKS", "if fresh.slot > TASKS"),
    (OWNERS, "ignore the old owner scan", "None => return false,", "None => 2,"),
    (OWNERS, "transfer even the last owner", "refs > 1", "refs > 0"),
    (OWNERS, "skip the next generation check", "target.next_generation() == Some(fresh.generation)", "true"),
    (OWNERS, "reuse a vacant slot still named by a task", "target.accounts_for(fresh.slot, tasks)", "true"),
)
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
    extras = (OWNERS, DETACH, MEMBERS, EXEC, FILES, BIND)
    table_mutations = (EXEC_MUTATIONS + FILE_MUTATIONS + BIND_MUTATIONS + SPLIT_MUTATIONS
                       + OWNER_MUTATIONS + DETACH_MUTATIONS)
    verify(SOURCE, PROOF, table_mutations + MUTATIONS, check, 10, extra_sources=extras,
           extra_filters=("resources::tests::shared_exec_", "resources::tests::private_files_",
                          "process::tests::shared_vm::", "process::tests::files::",
                          "process::tests::limits::", "scheduler::worker_tests::",
                          "scheduler::worker_tests::shared_exec_",
                          "process::tests::anonymous::clear_tid_", "system::local::tests::"))
    # The entry theorems are generic over the slot count. The composition
    # indexes the actual fixed-size pools, so exercise every table width.
    for cfg, feature in (("server_root", "server-root"), ("xavier_root", "xavier-root")):
        verify(SOURCE, PROOF, table_mutations, check, 10, cfg=cfg,
               profile=("--features", f"image,{feature}", "--bin", "keruba-linux"),
               extra_sources=extras)
