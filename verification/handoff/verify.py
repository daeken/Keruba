#!/usr/bin/env python3
"""Verify the linked reservation logic and challenge its executable checks."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/handoff.rs")
RECIPIENT = Path("kernel/linux/src/recipient.rs")
PROOF = Path("verification/handoff/proof.rs")
MUTATIONS = (
    (RECIPIENT, "ignore the last CPU on admission", "if self.owner.cpu != now.owner.cpu", "if false"),
    *((RECIPIENT, f"ignore the selected {field}", f"|| self.owner.{field} != now.owner.{field}", "")
      for field in ("task", "tid", "leader", "pid", "vm", "generation")),
    *((RECIPIENT, f"ignore the selected {field}", f"|| self.{field} != now.{field}", "")
      for field in ("principal", "root", "root_generation")),
    (RECIPIENT, "keep the previous CPU", "Some(Choice { owner: Recipient { cpu, ..self.owner }, ..self })",
     "Some(self)"),
    *((SOURCE, f"lose the request {field}", f"{field}: choice.{member},", f"{field}: 0,")
      for field, member in (("cpu", "owner.cpu"), ("task", "owner.task"), ("principal", "principal"),
                            ("slot", "root"), ("generation", "root_generation"))),
    (PROOF, "skip the identity read before issue", "winner.admit(observed_now, cpu)", "winner.admit(Some(winner), cpu)"),
    (PROOF, "take before validating the reservation", "let epoch = s.issue_epoch(ticket, count, sharing)?;",
     "let epoch = s.epoch.wrapping_add(1);"),
    (RECIPIENT, "lose the thread on incomplete dispatch", "if thread.is_none() || root.is_none() {",
     "if thread.is_none() || root.is_none() { *thread = None;"),
    (RECIPIENT, "lose the root on incomplete dispatch", "if thread.is_none() || root.is_none() {",
     "if thread.is_none() || root.is_none() { *root = None;"),
    (RECIPIENT, "misroute a selected task", "Some((owner, thread.take()",
     "Some((Recipient { task: 0, ..owner }, thread.take()"),
    (RECIPIENT, "return to another CPU", "if self.cpu != now.cpu", "if false"),
    *((RECIPIENT, f"ignore the returned {field}", f"|| self.{field} != now.{field}", "")
      for field in ("task", "tid", "leader", "pid", "vm", "generation")),
    (RECIPIENT, "overwrite an occupied thread", "|| thread.is_some()", ""),
    (RECIPIENT, "overwrite an occupied root", "|| root.is_some()", ""),
    (RECIPIENT, "report success without a thread", "*thread = Some(pair.0);", ""),
    (RECIPIENT, "report success without a root", "*root = Some(pair.1);", ""),
    (PROOF, "restore the pre-trap registers", "((identity, _), original)",
     "((identity, registers), original)"),
    (PROOF, "ignore a recipient change", "returned.restore(current,", "returned.restore(Some(chosen),"),
    (SOURCE, "share a reference-free VM", "sharing.owners == 0 || ", ""),
    (SOURCE, "accept impossible snapshot count", "sharing.snapshots > sharing.aliases", "false"),
    (SOURCE, "let a second owner overlap", "sharing.owners > 1", "sharing.owners > 2"),
    (SOURCE, "let shared mutable pages overlap", "sharing.aliases > sharing.snapshots", "false"),
    (SOURCE, "serialize immutable text", "sharing.aliases > sharing.snapshots", "sharing.aliases != 0"),
    (SOURCE, "wait on the wrong CPU", "self.waiting = ticket.cpu;", "self.waiting = 1;"),
    (SOURCE, "admit another entry before return", "if self.waiting != 0 { return false; }", ""),
    (SOURCE, "overlook a required return", "self.waiting != 0\n                }", "false\n                }"),
    (SOURCE, "touch an alias before return", "!self.must_wait() && self.idle(slot)", "self.idle(slot)"),
    (SOURCE, "open after an unrelated return", "if self.waiting == source {", "if self.waiting != 0 {"),
    (SOURCE, "never reopen after return", "self.waiting = 0;", "self.waiting = source;"),
    (SOURCE, "exclude the dispatcher", "let mut free = 1usize;", "let mut free = 0usize;"),
    (SOURCE, "skip the last online CPU", "while [i < count]", "while [i + 1 < count]"),
    (SOURCE, "offer a busy CPU", "if self.active[i].is_none() {", "if self.active[i].is_some() {"),
    (SOURCE, "offer the preceding CPU", "free |= 1usize << i;", "free |= 1usize << (i - 1);"),
    (SOURCE, "miss a held slot", "if t.slot == slot {", "if t.slot == slot && i != 2 {"),
    (SOURCE, "share a processor", "ticket.cpu == t.cpu || ", ""),
    (SOURCE, "share a task", " || ticket.task == t.task", ""),
    (SOURCE, "share an address space", "ticket.slot == t.slot || ", ""),
    (SOURCE, "share a principal", " || ticket.principal == t.principal", ""),
    (SOURCE, "assign the dispatcher", " || ticket.cpu == 0", ""),
    (SOURCE, "allow offline CPUs", "ticket.cpu >= count", "ticket.cpu >= CPUS"),
    (SOURCE, "allow generation zero", "ticket.generation == 0 || ", ""),
    (SOURCE, "wrap the sequence", "self.epoch.checked_add(1)", "Some(self.epoch.wrapping_add(1))"),
    *((SOURCE, f"pair without checking {name}", check, "true")
      for name, check in (
          ("CPU 0", "b.cpu == 0"), ("distinct tasks", "a.task != b.task"),
          ("distinct TIDs", "a.tid != b.tid"), ("worker TID", "a.tid > 0"),
          ("local TID", "b.tid > 0"), ("live PID", "a.pid > 0"),
          ("live VM", "a.generation != 0"), ("group PID", "a.pid == b.pid"),
          ("leader slot", "a.leader == b.leader"), ("VM slot", "a.vm == b.vm"),
          ("VM generation", "a.generation == b.generation"),
          ("local principal", "local.principal != 0"),
          ("distinct principals", "worker.principal != local.principal"),
          ("root slot", "worker.root == local.root"),
          ("root generation", "worker.root_generation == local.root_generation"),
          ("VM owners", "sharing.owners >= 2"), ("vacancy", "self.vacant()"),
      )),
    (SOURCE, "skip a reserved CPU on joint admission", "if self.active[i].is_some() {",
     "if i != 3 && self.active[i].is_some() {"),
    (SOURCE, "leave CPU 0 unreserved", "self.local = Some(here);", "self.local = None;"),
    (SOURCE, "detach CPU 0 using an old epoch", "epoch: remote.epoch,", "epoch: 0,"),
    (SOURCE, "accept worker while CPU 0 is still attached", "self.local.is_some() || ", ""),
    *((SOURCE, f"ignore local withdrawal {field}", f"saved.{field} != here.{field}", "false")
      for field in ("cpu", "task", "principal", "slot", "generation", "epoch")),
    (SOURCE, "leave the local attachment in place", "self.local = None;", "self.local = Some(here);"),
    (SOURCE, "open before worker withdrawal", "self.local = None;", "self.local = None; self.waiting = 0;"),
    (PROOF, "wait for the local ticket in the worker queue", "s.accept(remote.cpu, remote)?,",
     "s.accept(remote.cpu, here)?,"),
    (SOURCE, "ignore receipt CPU", "t.cpu != receipt.cpu || ", ""),
    (SOURCE, "ignore receipt task", " || t.task != receipt.task", ""),
    (SOURCE, "ignore receipt principal", "t.principal != receipt.principal || ", ""),
    (SOURCE, "ignore receipt slot", " || t.slot != receipt.slot", ""),
    (SOURCE, "ignore receipt generation", "t.generation != receipt.generation || ", ""),
    (SOURCE, "replay an old receipt", " || t.epoch != receipt.epoch", ""),
    (SOURCE, "leave the reservation active",
     "let run = self.active[source].take()?;\n                    Some(run.context)", "None"),
    (SOURCE, "return a different CPU's context", "self.active[source].take()?",
     "self.active[(source + 1) % CPUS].take()?"),
    (SOURCE, "lose the returned context", "Some(run.context)", "None"),
    (SOURCE, "replace the dispatch timestamp", "Some(Run { ticket: signed, sent, context });",
     "Some(Run { ticket: signed, sent: 0, context });"),
    (SOURCE, "read a different CPU's timestamp",
     "match &self.active[cpu] {\n                        Some(run) => Some(run.sent),",
     "match &self.active[0] {\n                        Some(run) => Some(run.sent),"),
    (SOURCE, "hide a reserved CPU from the shutdown check",
     "match &self.active[cpu] {\n                        Some(run) => Some(run.ticket.task),",
     "match &self.active[cpu] {\n                        Some(run) => if cpu == 3 { None } else { Some(run.ticket.task) },"),
    (PROOF, "exchange the two recovered contexts", "Some((a, b))", "Some((b, a))"),
    (PROOF, "collect the previous CPU's reply", "Some(t) = replies[cpu]", "Some(t) = replies[cpu - 1]"),
    (PROOF, "misplace a returned context", "contexts[cpu] = s.accept", "contexts[0] = s.accept"),
    (PROOF, "only check online workers for outstanding work", "while i < CPUS", "while i < count"),
    (PROOF, "declare a partial drain complete", "return (contexts, false);", "return (contexts, true);"),
)


if __name__ == "__main__":
    verify(SOURCE, PROOF, MUTATIONS, "memory::", 54, extra_sources=(RECIPIENT,),
           extra_filters=("recipient::", "scheduler::worker_tests::"))
