# SMP task selection and CPU placement

Run the [pinned Verus checks](../../docs/verification.md) with

```sh
VERUS=/absolute/path/to/verus python3 -B verification/selection/verify.py
```

The hosted Xavier disk-root tests use the storage-only profile in the
root Cargo workspace and run offline.

The [image](../../kernel/linux/src/scheduler.rs) and [verifier](proof.rs)
expand the same [scans and placement code](../../kernel/linux/src/selection.rs)
and [identity comparison](../../kernel/linux/src/recipient.rs).
The image passes its actual task table. The proof represents the fields
observed by the scans and the identity projected by `Task::choice`.
The scans inspect the state, the presence of a context and a pending
call, and the affinity mask. Registers stay opaque. The image and the
proof use the same [CPU capacity](../../kernel/linux/src/cpu_capacity.rs).
The runner verifies every production combination of CPU capacity and task
table size. The standard and server-root profiles use four CPUs with 16
and 32 task slots respectively. The Xavier initramfs and Xavier disk root
profiles use eight CPUs with 16 and 64 task slots respectively.

## What is verified

A slot is eligible if it is live, its context is with the dispatcher,
it is not blocked on this pass and it has either a pending service or a
permitted free CPU. A pending syscall can be retried by the dispatcher
regardless of user affinity.

- Selection visits the slots in cyclic order from the supplied cursor.
  It returns the first eligible index and advances the cursor to the
  following slot. It returns no index exactly when none is eligible and
  in that case restores the original cursor.
- `pick` captures the winning slot's identity from the same read-only
  table. `place` requires that identity to match a live context with no
  pending retry in a second observation. The last CPU, task slot, TID,
  leader slot, PID, VM pool key, execution principal and translation key
  must all agree. The new placement changes only the target CPU and
  uses the current affinity and free mask. The new view can include a
  signal frame after a pending retry was interrupted, or a different set
  of runnable peers. Serving a retry ends the turn. Even a successful
  retry requires a fresh selection before user entry.
- Every eligible slot other than the winner gets strictly closer to
  the next cursor, counting forward around the ring. The proof composes
  this result across a table length of arbitrary decisions with connected
  cursors (16, 32 or 64 depending on the build).
  A slot eligible throughout must win at least once. Other slots, masks,
  pending calls and blocked sets may change between decisions.
  The bound needs only the decrease in distance proved for each scan.
  The exact first-winner rule is proved separately.
- The peer scan finds exactly whether a different live thread with a
  local context, no pending service and affinity for CPU 0 exists.
  Siblings count. A lone thread prefers CPU 0. With a peer it takes the
  lowest numbered permitted free worker and falls back to CPU 0 if
  allowed. It returns no CPU precisely when the free and affinity masks
  have no common CPU in the profile.
- For a free mask confined to the configured CPUs and an unchanged view,
  a selected slot without a pending call always has a placement. The
  [reservation table](../handoff/README.md) supplies that mask. Its
  separate proof relates each worker bit to the issue decision on the
  same snapshot, given the other requirements for issuing a ticket.

## Choosing a sibling

The [paired path](../../kernel/linux/src/scheduler/paired.rs) tries the
next cyclic winner on the original free mask. On refusal it leaves the
input cursor alone. It cannot advance past a different process, a pending
retry or an incompatible CPU assignment to pick a later sibling.

Both winners must still match their saved identities, including their
previous CPU. They must name distinct live slots with the same process
and VM keys. The second thread's signals and the supplied group signals
are checked together to exclude an unmasked delivery.

The placement step tries the first thread on a worker and the second
on CPU 0. If that fails it tries the same two slots with the local
and worker roles exchanged. Each accepted assignment matches both
affinity masks and the current free mask. For eligible siblings,
`legal_assignment` shows that any valid split between CPU 0 and a
worker rules out refusal at this step. The lowest eligible worker wins.
The hosted test enumerates both affinities, free mask and saved CPU
of the first winner over CPUs 0–3. It compares all 16,384 combinations
against the six ordered CPU assignments. A second test checks both
placement orders for every worker in the profile and refuses the pair
when either required CPU is busy.

The separate [reservation check](../handoff/README.md#withdrawing-two-attachments)
requires matching root generations, distinct TIDs and principals and
a vacant worker table.

After the first service turn, `pending_return` accepts the other trap
exactly when its full saved identity remains in the live slot. This
includes the translation generation, which can change across exec even
when the group, task slot and VM object survive.

The signal projections and group state are inputs. The cursor result
assumes the caller uses it only after the joint reservation succeeds.

## Serving the two traps

The [dispatcher](../../kernel/linux/src/scheduler/paired.rs) and
[proof](returns.rs) expand the same
[service code](../../kernel/linux/src/scheduler/return_pair.rs). Both
register frames have returned and CPU 0 has activated the shared map.
Each saved interval must go to its own task exactly once before either
handler runs. The first winner goes first unless the other thread took
a synchronous fault. That gives the fault handler the original mapping
when the sibling is about to change it. An interrupt alone never
overrides winner order.

The first handler can replace the **entire task table**. The control
flow must reactivate and serve the other trap exactly when its saved
identity still matches a live task in the new table. This uses the same
`pending_return` check as the image. The proof models the handler calls
and their inputs. It assumes accurate trap classification, slot and
register observations, accounting, and activation. It makes no claim
about the correctness of the two handlers themselves. The
[hosted tests](../../kernel/linux/src/scheduler/worker_tests.rs)
exercise group exit, exec into a reused slot, a surviving sibling, CPU
timers and permission faults with the real handlers.

## Checks

For each profile the runner requires 65 changes to the executable
code to produce contract failures. Both Xavier profiles also reject a
placement scan limited to CPUs 0–3. The Xavier disk-root profile also
rejects a selection scan that stops after 32 visits. [Host tests](../../kernel/linux/src/selection_tests.rs)
use the full task and context types. They compare the winner at every
cursor against a rotated bit mask. The 16-slot tests cover all 65,536
ready sets. The 32-slot tests put each of those patterns in the low half,
the high half, both halves and a mirrored pair of halves. The 64-slot
tests place each pattern in each quarter, repeat it in the first
two quarters, and mirror it across the full table. The hosted tests also
check every pair of affinity and free masks at the configured CPU capacity
with and without a peer, and distinguish
retry from EL0 entry. A changing set of competitors exercises the tight
bound with each slot winning on the last possible turn.

## Boundary

When a live task has a nonzero nice value, the [priority code](../../kernel/linux/src/priority.rs)
restricts the scan to the ready tasks with the most scheduling credit.
The proof takes that blocked mask as input. It covers the scan after
weighting. The [priority proof](../priority/README.md) checks the credit
computation and debit. Long-term CPU shares remain outside both proofs.

The bound counts selections of a continuously eligible **slot**. It
does not assert that a PID survives slot reuse or that the dispatcher
reaches the next decision by a deadline. A worker may remain busy,
a task can be blocked or its state may change during signal delivery.
The [dispatcher](../../kernel/linux/src/scheduler.rs) rechecks placement
after delivery. The proof assumes that `Task::choice` reads the actual
task, pool keys and context faithfully. Deriving the other inputs,
carrying the cursor through the running image and establishing timer,
syscall and shutdown progress remain open under
[`PO-M4-SMP` and `PO-M4-CONTEXT`](../inventory.json).
