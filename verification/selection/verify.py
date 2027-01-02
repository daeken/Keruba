#!/usr/bin/env python3
"""Verify the shared scheduling scans and exercise the full Rust task type."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/selection.rs")
CAPACITY = Path("kernel/linux/src/cpu_capacity.rs")
RECIPIENT = Path("kernel/linux/src/recipient.rs")
PROOF = Path("verification/selection/proof.rs")
RETURNS = Path("kernel/linux/src/scheduler/return_pair.rs")
MODEL = Path("verification/selection/returns.rs")
SOURCES = (CAPACITY, RECIPIENT, RETURNS, MODEL)
MUTATIONS = (
    (RETURNS, "omit the local charge", "turns.charge(local.0.owner.task, local.1);", ""),
    (RETURNS, "charge the worker to the local task", "charge(worker.0.owner.task", "charge(local.0.owner.task"),
    (RETURNS, "charge the wrong interval", "charge(worker.0.owner.task, worker.1)",
     "charge(worker.0.owner.task, local.1)"),
    (RETURNS, "omit the worker charge",
     "turns.charge(worker.0.owner.task, worker.1);", ""),
    (RETURNS, "ignore the first winner", "first == local.0.owner.task", "true"),
    (RETURNS, "treat an IRQ like a fault", "!b.1.irq && ", ""),
    (RETURNS, "classify the wrong trap", "syscall(b.0.owner.task)", "syscall(a.0.owner.task)"),
    (RETURNS, "allow unmap before fault classification", "!b.1.irq &&", "false &&"),
    (RETURNS, "serve the wrong slot first", "finish(a.0.owner.task,", "finish(b.0.owner.task,"),
    (RETURNS, "cross the two returned slices", "a.1, false", "b.1, false"),
    (RETURNS, "reactivate before the first handler", "a.1, false", "a.1, true"),
    (RETURNS, "trust the pre-syscall identity",
     "if pending_return(&turns.kernel.tasks, b.0)", "if true"),
    (RETURNS, "skip a surviving trap", "if pending_return(&turns.kernel.tasks, b.0)", "if false"),
    (RETURNS, "check the retired peer instead", "pending_return(&turns.kernel.tasks, b.0)",
     "pending_return(&turns.kernel.tasks, a.0)"),
    (RETURNS, "serve the same trap twice", "finish(b.0.owner.task, b.1", "finish(a.0.owner.task, a.1"),
    (RETURNS, "forget the second activation", "b.1, true", "b.1, false"),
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
    *((SOURCE, f"ignore peer {label}", value, "false")
      for label, value in (
          ("self selection", "a.task == b.task"),
          ("leader", "a.leader != b.leader"),
          ("PID", "a.pid != b.pid"),
          ("VM slot", "a.vm != b.vm"),
          ("VM generation", "a.generation != b.generation"),
      )),
    (SOURCE, "ignore peer thread pending bits", "(signals.pending() | shared)", "shared"),
    (SOURCE, "ignore peer shared pending bits", "(signals.pending() | shared)", "signals.pending()"),
    (SOURCE, "forget peer mask", " & !signals.mask()", ""),
    (SOURCE, "pair CPU zero twice", "free & !1usize", "free"),
    (SOURCE, "pair two workers", "free & 1usize", "free"),
    (SOURCE, "place peer on CPU zero when unavailable", "free & 1usize", "1usize"),
    (SOURCE, "select the peer in both places", "first = place(tasks, lead,", "first = place(tasks, winner,"),
    (SOURCE, "select the lead in both places", "second = place(tasks, winner,", "second = place(tasks, lead,"),
    (SOURCE, "put the first on the wrong CPU class", "if local_first { local } else { workers }",
     "if local_first { workers } else { local }"),
    (SOURCE, "put the peer on the wrong CPU class", "if local_first { workers } else { local }",
     "if local_first { local } else { workers }"),
    (SOURCE, "swap the winner order", "Some((first, second))", "Some((second, first))"),
    (SOURCE, "skip the first arrangement", "if let Some(pair) = split_cpus(tasks, lead, winner, free, false)",
     "if let Some(pair) = split_cpus(tasks, lead, winner, free, true)"),
    (SOURCE, "ignore the alternate assignment", "split_cpus(tasks, lead, winner, free, true)", "None"),
    (SOURCE, "drop a pair after both CPUs were placed", "return Some(pair);", "return None;"),
    (SOURCE, "retry with unavailable CPUs", "split_cpus(tasks, lead, winner, free, true)",
     "split_cpus(tasks, lead, winner, 15, true)"),
    (SOURCE, "skip the next winning peer", "pick(tasks, blocked, start, free)", "pick(tasks, blocked, 0, free)"),
    (SOURCE, "advance after refusing the next peer", "return (start, None);\n                };",
     "return (next, None);\n                };"),
    (SOURCE, "drop an admitted peer turn", "(next, Some(peer))", "(start, None)"),
    (SOURCE, "lose the second cursor update", "(next, Some(peer))", "(start, Some(peer))"),
    (SOURCE, "serve an old trap after exec", "expected.admit(tasks[i].choice(i), expected.owner.cpu)",
     "expected.admit(Some(expected), expected.owner.cpu)"),
    (SOURCE, "take the wrong task after exit", "expected.admit(tasks[i].choice(i), expected.owner.cpu)",
     "expected.admit(tasks[0].choice(i), expected.owner.cpu)"),
)


if __name__ == "__main__":
    tests = "scheduler::selection::tests::"
    every_worker = tests + "sibling_pair_can_run_on_every_worker_in_either_order"
    paired = ("scheduler::worker_tests::paired::", every_worker)
    verify(SOURCE, PROOF, MUTATIONS, tests, 18, extra_sources=SOURCES, extra_filters=paired)
    verify(SOURCE, PROOF, MUTATIONS, tests, 7, cfg="server_root", extra_sources=SOURCES,
           profile=("--features", "image,server-root", "--bin", "keruba-linux"),
           extra_filters=(every_worker,))
    xavier = MUTATIONS + (
        (SOURCE, "omit upper Xavier CPUs from placement", "while [n < MAX_CPUS]",
         "while [n < MAX_CPUS && n < 4]"),
    )
    verify(SOURCE, PROOF, xavier, tests, 18, cfg="keruba_xavier", extra_sources=SOURCES,
           profile=("--features", "xavier", "--bin", "keruba-linux"), extra_filters=paired)
    xavier_root = xavier + (
        (SOURCE, "omit the upper 32 task slots", "while [visited < TASKS]",
         "while [visited < TASKS && visited < 32]"),
    )
    verify(SOURCE, PROOF, xavier_root, tests, 8, cfg=("keruba_xavier", "xavier_root"),
           profile=("--features", "xavier-root,paired", "--bin", "keruba-linux"),
           extra_sources=SOURCES, extra_filters=(every_worker,))
