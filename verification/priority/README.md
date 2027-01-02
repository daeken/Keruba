# Weighted scheduling

Keruba uses smooth weighted round robin when any live task has nonzero
niceness. The [scheduling loop](../../kernel/linux/src/scheduler.rs)
asks for a candidate mask. The [selection proof](../selection/README.md)
covers the scan from the current cursor with that mask. The credit
calculation happens before the scan. A thread blocked on a PI mutex
lends its weight to the lock owner while the scheduler evaluates the
proposal. The [donation proof](../pi-donation/README.md) checks the
effective nice calculation on a supplied graph. The weight proof below
takes those effective values as inputs.

## One turn

The dispatcher and [proof](proof.rs) compile the same
[proposal and debit](../../kernel/linux/src/priority/weights.rs).
The runner checks these properties with 16 slots on the default
profile, 32 on server-root, and 64 on the eight-CPU Xavier disk-root profile.

* A slot needs a live thread, a saved context and a clear blocked bit.
  A pending syscall can run on the dispatcher. Other threads need a free
  CPU in their affinity mask.
* Each eligible slot earns `20 - nice`. An ineligible slot keeps its
  previous balance. Only eligible slots tied for the maximum **after**
  earning can win. If none qualify, the candidate mask excludes all
  slots and the turn costs zero.
* Applying the proposal installs exactly these balances and returns the
  candidate mask and sum of eligible weights. The winner pays that sum.
  Addition and subtraction each saturate independently at the limits
  of a signed 32-bit credit. The proof admits any starting balance and
  every representable signed 8-bit nice value. The syscall path limits
  nice to the Linux range of −20 through 19.
* For a prospective [second thread](../../kernel/linux/src/scheduler/paired.rs),
  computing the proposal only reads the tasks. The commit operation
  rejects an out-of-range or masked choice without changing any slot.
  On success it installs the proposal, debits just that slot once and
  preserves the rest of each projected task, including niceness and I/O
  priority. The proof composes these operations with an arbitrary
  proposed slot on one snapshot.
* When both arithmetic steps fit without clipping, a prefix-sum
  induction shows that the total balance after the turn equals the
  total balance before it. The eligible set may change on the next turn.

For example, starting at zero, a nice-0 and a nice-10 thread earn 20
and 10. The first pays 30, leaving −10 and 10. On the next turn the
balances reach 10 and 20, so the second pays 30. A third turn leaves
both at zero after the first thread wins again.

## Limits and checks

The task projection exposes state, registers and pending-call presence,
affinity and priority. An opaque value represents the other fields.
The proof takes the blocked and free masks as observations. It does not
establish how the dispatcher derives them, when it decides to use weights,
which signals or traps arise between turns or whether it calls commit.
The assembly, interrupt timing and each task's actual CPU time remain
outside this result. A syscall can use much less time than a timer turn.

Run `python3 -B verification/priority/verify.py` with the
[pinned tools](../../docs/verification.md). Each profile checks the
original functions and requires contract failures for edits to the
readiness mask, clipping, maximum, commit and cost. The 64-slot case
also rejects dropping credits earned in slots 32–63. Hosted tests compare
the arithmetic with Rust's saturating operations at both limits and
exercise tied winners, refusals and unequal weights. The RAM profile
also exercises the dispatcher's paired path.
