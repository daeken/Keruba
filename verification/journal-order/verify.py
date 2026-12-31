#!/usr/bin/env python3
"""Verify publication barriers shared with the synchronous JBD2 writer."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path("kernel/linux/src/ext4/journal/commit/order.rs")
PROOF = Path("verification/journal-order/proof.rs")
MUTATIONS = (
    (SOURCE, "advertise the log before flushing its records",
     "$io.flush()?;\n        $io.write_active_header()?;",
     "$io.write_active_header()?;\n        $io.flush()?;"),
    (SOURCE, "write the commit marker before activating the header",
     "$io.write_active_header()?;\n        $io.write_commit_marker()?;",
     "$io.write_commit_marker()?;\n        $io.write_active_header()?;"),
    (SOURCE, "write journaled home blocks before flushing the commit marker",
     "$io.flush()?;\n        $io.write_home_blocks()?;",
     "$io.write_home_blocks()?;\n        $io.flush()?;"),
    (SOURCE, "retire the log before flushing journaled home blocks",
     "$io.flush()?;\n        $io.write_empty_header()",
     "$io.write_empty_header()?;\n        $io.flush()"),
    (SOURCE, "continue after the commit marker flush fails",
     "$io.write_commit_marker()?;\n        $io.flush()?;",
     "$io.write_commit_marker()?;\n        let _ = $io.flush();"),
    (SOURCE, "omit the journaled home writes",
     "        $io.write_home_blocks()?;\n", ""),
    (PROOF, "lose flushed records under an active header",
     "s.log_durable ==> c.records", "s.log_durable ==> true"),
    (PROOF, "expose a stale marker as a committed transaction",
     "if c.active && c.marker", "if c.marker"),
    (PROOF, "ignore active redo until its home has been checkpointed",
     "if c.active && c.marker", "if c.active && c.marker && c.new_home"),
    (PROOF, "allow the marker to persist before submission",
     "s.log_durable && c.marker ==>", "false && c.marker ==>"),
    (PROOF, "allow a new home before its submission",
     "c.new_home ==> s.homes_written", "false ==> s.homes_written"),
    (PROOF, "lose a flushed home after retirement",
     "s.homes_durable ==> c.new_home", "s.homes_durable ==> true"),
    (PROOF, "rule out early persistence during checkpoint",
     "s.homes_written || op == Operation::HomeBlocks", "s.homes_written"),
)

if __name__ == "__main__":
    verify(
        SOURCE, PROOF, MUTATIONS, "ext4::journal::commit::tests::", 2,
        profile=("--features", "disk", "--lib"),
    )
