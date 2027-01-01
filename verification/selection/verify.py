#!/usr/bin/env python3
"""Verify the shared scheduling scans and exercise the full Rust task type."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/selection.rs")
RECIPIENT = Path("kernel/linux/src/recipient.rs")
PROOF = Path("verification/selection/proof.rs")
MUTATIONS = (
    (SOURCE, "capture another slot", "Some(i) => tasks[i].choice(i)", "Some(i) => tasks[0].choice(i)"),
    (SOURCE, "save the wrong slot number", "Some(i) => tasks[i].choice(i)", "Some(i) => tasks[i].choice(0)"),
    (SOURCE, "lose a selected context", "Some(i) => tasks[i].choice(i)", "Some(i) => None"),
    (SOURCE, "execute before syscall retry", " || tasks[i].pending.is_some()", ""),
    (SOURCE, "use an old placement", "let cpu = choose_cpu(tasks, i, free)?;", "let cpu = winner.owner.cpu;"),
    (SOURCE, "substitute the previous observation", "winner.admit(tasks[i].choice(i), cpu)",
     "winner.admit(Some(winner), cpu)"),
    (SOURCE, "revalidate another thread", "winner.admit(tasks[i].choice(i), cpu)",
     "winner.admit(tasks[0].choice(i), cpu)"),
    (SOURCE, "enter on CPU zero after placement", "winner.admit(tasks[i].choice(i), cpu)",
     "winner.admit(tasks[i].choice(i), 0)"),
    (SOURCE, "restart at zero", "let mut i = start;", "let mut i = 0usize;"),
    (SOURCE, "skip the last position", "while [visited < TASKS]", "while [visited + 1 < TASKS]"),
    (SOURCE, "admit a stopped slot", "State::Live) && t.context.is_some() && !blocked",
     "State::Live | State::Stopped) && t.context.is_some() && !blocked"),
    (SOURCE, "reuse a remote context", "t.context.is_some() && !blocked", "!blocked"),
    (SOURCE, "ignore a blocked retry", " && !blocked[i]", ""),
    (SOURCE, "refuse a pending service", "t.pending.is_some() || ", ""),
    (SOURCE, "ignore free CPUs", "t.affinity & free != 0", "t.affinity != 0"),
    (SOURCE, "retain the winning cursor", "return (next, Some(i));", "return (i, Some(i));"),
    (SOURCE, "count self as a peer", "j != selected && ", ""),
    (SOURCE, "reserve CPU 0 for a pending retry", "t.pending.is_none() && ", ""),
    (SOURCE, "always prefer CPU 0", "mask & free == 1 || !local_peer(tasks, selected)", "true"),
    (SOURCE, "place on a busy worker", "mask & bit != 0 && free & bit != 0", "mask & bit != 0"),
    (SOURCE, "ignore worker affinity", "mask & bit != 0 && free & bit != 0", "free & bit != 0"),
    (SOURCE, "skip the last worker", "while [n < MAX_CPUS]", "while [n + 1 < MAX_CPUS]"),
    (SOURCE, "drop the local fallback", "if local { Some(0) } else { None }", "None"),
)


if __name__ == "__main__":
    tests = "scheduler::selection::tests::"
    verify(SOURCE, PROOF, MUTATIONS, tests, 5, extra_sources=(RECIPIENT,))
    verify(SOURCE, PROOF, MUTATIONS, tests, 5, cfg="server_root", extra_sources=(RECIPIENT,),
           profile=("--features", "image,server-root", "--bin", "keruba-linux"))
