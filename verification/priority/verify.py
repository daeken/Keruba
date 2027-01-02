#!/usr/bin/env python3
"""Verify the production weighted proposal and debit at each task limit."""

from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/priority/weights.rs")
PROOF = Path("verification/priority/proof.rs")

CHANGES = (
    ("wrap low credit to zero", "i32::MIN\n                } else", "0\n                } else"),
    ("wrap high credit to zero", "i32::MAX\n                } else", "0\n                } else"),
    ("invert nice", "20 - priority.nice", "20 + priority.nice"),
    ("allow a stopped thread", "matches!(t.state, State::Live)", "true"),
    ("earn without a context", "t.context.is_some()", "true"),
    ("earn while blocked", "!blocked[i] &&", "true &&"),
    ("require free CPU for a retry", "t.pending.is_some() || ", ""),
    ("ignore the available CPU mask", "t.affinity & free != 0", "t.affinity != 0"),
    ("forget the final weight", "let next = if ready[i] {", "let next = if ready[i] && i + 1 < TASKS {"),
    ("drop the total cost", "cost += w;", "cost += 0;"),
    ("retain the active balance", "saturate(p.credit as i64 + w as i64)", "p.credit"),
    ("reset an inactive balance", "p.credit\n                        };", "0i32\n                        };"),
    ("take the minimum", "next > high", "next < high"),
    ("compare an ineligible slot", "if ready[i] && next", "if next"),
    ("let a sleeping task tie", "!ready[j] || credit[j]", "credit[j]"),
    ("exclude a tied winner", "credit[j] != high", "credit[j] <= high"),
    ("install a neighboring credit", "= turn.credit[i];", "= turn.credit[0];"),
    ("lose unrelated priority", "tasks[i].priority.credit =", "tasks[i].priority.io = 0; tasks[i].priority.credit ="),
    ("report the wrong cost", "(turn.blocked, turn.cost)", "(turn.blocked, 0)"),
    ("reverse the debit", "as i64 - cost as i64", "as i64 + cost as i64"),
    ("skip a valid last slot", "winner >= TASKS", "winner >= TASKS - 1"),
    ("admit a masked slot", " || turn.blocked[winner]", ""),
    ("debit after refusal", "return false;", "charge(&mut tasks[0], 1); return false;"),
    ("discard all new balances", "let (_, cost) = apply(turn, tasks);", "let cost = turn.cost;"),
    ("charge a different slot", "charge(&mut tasks[winner], cost);", "charge(&mut tasks[0], cost);"),
    ("charge twice", "charge(&mut tasks[winner], cost);",
     "charge(&mut tasks[winner], cost); charge(&mut tasks[winner], cost);"),
)
MUTATIONS = tuple((SOURCE, *change) for change in CHANGES)

if __name__ == "__main__":
    priority = "priority::tests::"
    workers = "scheduler::worker_tests::paired::"
    verify(SOURCE, PROOF, MUTATIONS, priority, 10,
           extra_filters=(workers + "a_niced_sibling", workers + "refusing_a_weighted_turn"))
    verify(SOURCE, PROOF, MUTATIONS, priority, 7, cfg="server_root",
           profile=("--features", "image,server-root", "--bin", "keruba-linux"))
    xavier = MUTATIONS + (
        (SOURCE, "ignore credit earned in the upper 32 slots", "let next = if ready[i] {",
         "let next = if ready[i] && i < 32 {"),
    )
    verify(SOURCE, PROOF, xavier, priority, 7, cfg=("keruba_xavier", "xavier_root"),
           profile=("--features", "xavier-root,paired", "--bin", "keruba-linux"))
