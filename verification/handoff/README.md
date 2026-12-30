# SMP execution reservations

The [linked code](../../kernel/linux/src/handoff.rs) belongs to the sole
dispatcher. A secondary holds one reservation from publication of an
execution request through return of its register frame. CPU 0 checks its
own admission against the same table. It cannot dispatch another process
while it is in EL0. The [platform contract](../../docs/smp.md) describes
the stack, mailbox and page-table boundary.

Use the [pinned Verus setup](../../docs/verification.md) and run

```sh
VERUS=/absolute/path/to/verus python3 -B verification/handoff/verify.py
```

The proof and the image expand the same executable bodies. All three array
scans share their initialization, loop condition, body, increment and
result. The proof expansion adds contracts and loop invariants. The runner
uses `--no-cheating`, checks the Verus and Rust versions, challenges the
contracts with 30 changes in private copies and runs the host memory tests.

## What the contracts establish

- Construction gives an empty table with sequence zero. A valid entry
  belongs to its own nonzero CPU index, with nonzero generation, principal
  and sequence. Distinct entries have distinct CPU, task, principal, space
  slot and sequence. A different generation of a busy slot is still busy.
- The free mask always includes CPU 0. Each other bit is set exactly
  when that worker is online and its reservation is empty. No bit above
  CPU 3 can be set. This supplies the four-bit bound used by the
  [placement proof](../selection/README.md). For a secondary request
  satisfying the non-CPU requirements, its bit is set exactly when
  issue would succeed on this snapshot. The scheduler still has to
  supply the right process and use the snapshot before it changes.
- The admission scan checks every entry. Issue succeeds exactly for a
  compatible request, an online secondary within the four-CPU bound,
  nonzero generation and principal, and room to advance the sequence.
  It changes one slot, preserves all other reservations and advances the
  sequence exactly once. The sequence never wraps.
- Each reservation holds its ticket, dispatch time and suspended context
  in the same record. Issue stores the supplied context or returns it
  unchanged on failure. A successful completion returns exactly the
  stored context and clears just that reservation. It requires the
  matching ticket on the reporting CPU. Rejection preserves the entire
  table. The task and timestamp queries observe that same record.
- These properties hold for arbitrary context values. The image instantiates
  the table with the memory service's noncopyable `Context`. The dispatcher
  updates the register frame only after recovering that context.
- The idle scan is exact for every slot. The memory service checks it
  on authorization, withdrawal and recycling. The local admission scan
  additionally checks task, principal and CPU. These are decisions on the
  values supplied by the caller.
- Each issue and return proves the same step relation. Induction over
  steps keeps a live reservation until its matching return. A stale receipt
  at or below the sequence already issued stays stale, including when the
  slot is reused. The executable round trip issues, consumes and reissues
  the same request and rejects the first receipt during the second run.
  It recovers both original contexts in order. A native test also collects
  two processors out of order using noncopyable values.

## Shutdown

The [drain pass](proof.rs) is a finite client of the linked `sent`,
`accept` and `task` methods. It starts from any valid table and takes an
optional receipt per CPU. It allows missing, duplicated, misplaced and
stale receipts. It issues no work. For each worker with a matching receipt,
the output at that CPU is the original context. Every other reservation
survives unchanged, including any outside the reported online set.

The final scan of **all four** task entries reports empty exactly when
every initially occupied worker was online and supplied its matching
receipt. This is equivalent to every address-space slot being unreserved.
The check would fail if it inspected only the reported online set.

The [dispatcher](../../kernel/linux/src/scheduler.rs) waits for each
outstanding worker and treats a mismatched receipt as a terminal error.
The proof models one collection pass. It leaves the wait, the connection
to the worker mailboxes and the hardware park operation open.

## Limits

One table is assumed to be authoritative. A ticket carries identity and
ordering information. The memory service must construct it from the
correct live context and take all relevant paths through the checks.
The contracts identify which context comes back from the table. They
do not establish the provenance of the incoming register values. A successful comparison
cannot establish that the hardware completed a TLB invalidation.
Atomic publication, physical CPU identity, assembly, timer progress,
frame ownership and the scheduler's use of the decisions remain separate
obligations in the [inventory](../inventory.json).
