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

The proof and the image expand the same executable bodies. All four array
scans share their initialization, loop condition, body, increment and
result. The proof expansion adds contracts and loop invariants. The
[shared CPU capacity](../../kernel/linux/src/cpu_capacity.rs) selects
four slots for other builds and eight for Xavier. The runner uses
`--no-cheating`, checks the Verus and Rust versions, and runs the hosted
memory, recipient and worker scheduling tests at both capacities.
It requires 155 private edits to fail the contracts on each capacity,
plus one edit that omits the upper four slots from the Xavier free mask.

## What the contracts establish

- Construction gives an empty table with sequence zero. A valid entry
  belongs to its own nonzero CPU index, with nonzero generation, principal
  and sequence. Distinct entries have distinct CPU, task, principal, space
  slot and sequence. A different generation of a busy slot is still busy.
- The free mask always includes CPU 0. Each other bit is set exactly
  when that worker is online and its reservation is empty. The mask
  covers CPUs 0–3 or 0–7, depending on the build. This supplies the bound
  used by the [placement proof](../selection/README.md). For a secondary request
  satisfying the non-CPU requirements, its bit is set exactly when
  issue would succeed on this snapshot. The scheduler still has to
  supply the right process and use the snapshot before it changes.
- The admission scan denies all entries while a shared run requires
  collection. Otherwise it checks every entry. Issue succeeds exactly
  for a compatible request with a positive owner count and a snapshot
  count no greater than the alias count, an online secondary within
  the configured CPU capacity, nonzero generation and principal, and room to
  advance the sequence.
  It changes one slot, preserves all other reservations and advances the
  sequence exactly once. The sequence never wraps.
- Each reservation holds its ticket, dispatch time and suspended context
  in the same record. Issue stores the supplied context or returns it
  unchanged on failure. A successful completion returns exactly the
  stored context and clears just that reservation. It requires the
  matching ticket on the reporting CPU after any local attachment
  has been withdrawn. Rejection preserves the entire
  table. The task and timestamp queries observe that same record.
- These properties hold for arbitrary context values. The image instantiates
  the table with a recipient and the memory service's noncopyable
  `Context`. The dispatcher updates the register frame only after recovering that context.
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
  two processors out of order using noncopyable values. Another hosted
  test checks every online count and reservation subset, including CPU 7
  on Xavier, and checks that stale receipts preserve the free mask.

## Waiting for a shared run

A dispatch with multiple owners of one address space, or any alias
outside the immutable snapshot pool, records the CPU that must return.
Already running independent workers may finish. The table denies new
worker reservations, local admission and mapping access to every slot
until the matching receipt. The proof binds the wait to the newest
live ticket, shows that both refused requests and unrelated returns
preserve it, and checks that collecting the matching receipt releases it.
With one owner and only immutable snapshots or no aliases, an independent
dispatch can still overlap. An idle slot and a free CPU can therefore
both be unavailable for another dispatch while a return is required.

Before transferring the registers and root, the [scheduler](../../kernel/linux/src/scheduler.rs)
checks the VM count against the task array. The [resource proof](../resource-lifetime/README.md#counting-owners-before-a-handoff)
covers that query. The [memory service](../../kernel/linux/src/memory.rs)
supplies the root's alias and immutable snapshot counts and uses the table
decision to request collection. The reservation proof still assumes it
receives accurate inputs. Key publication, alias accounting, routing
all accesses through the guard and hardware progress remain separate.

## Withdrawing two attachments

A paired reservation starts only with an empty worker table and at least two VM owners.
Two choices must agree on the leader, PID, VM key and translation
generation and slot. They must differ in CPU, task slot, positive TID
and nonzero principal. Ordinary admission still checks the worker CPU,
sharing counts and epoch. The single worker run owns the context and
root. CPU 0 receives a local ticket at the same epoch.

The [pair cycle](proof.rs) tries the exact worker receipt early. The
table refuses it and denies ordinary entry and mapping access. A local
withdrawal requires all six fields of the CPU 0 ticket. Even a successful
one leaves the worker, the wait and the epoch intact. An arbitrary worker
receipt then either returns the original context or leaves it available
for the exact receipt. Neither ticket can be consumed twice. Across
steps a stale local receipt stays stale, including after CPU and root
reuse.

## Checking the local page table

[The same local step](../../kernel/linux/src/local_cycle.rs) runs in
both ports and in Verus. It checks the exact held ticket and requires
distinct user and idle tables. CPU 0 makes three observations of the
selected slot and the installed translation table.

| Point | Slot | Installed table |
| --- | --- | --- |
| Before arming the timer | Ticket slot | User |
| Back from the trap, timer stopped | Ticket slot | User |
| After requesting local withdrawal | None | Idle |

AArch64 reads the first descriptor of CPU 0's root. x86-64 reads CR3.
Changing the software slot alone cannot satisfy the final check.
[The engine model](local.rs) permits the slot and table to disagree at
any of the three observations. It also provides an arbitrary trap,
saved frame and timestamps. The proof checks the order of calls,
interrupt acknowledgement and exactly which frame and readings return.

The `checked_pair_cycle` proof reserves both tickets and offers the
worker's exact reply too early. A failed local check keeps the entire
reservation table unchanged, so the reply is still refused and the
root remains unavailable. After a successful local step the worker
still owns the root. Its exact return restores the saved context with
the supplied worker frame. A duplicate cannot replace it. The
[host tests](../../kernel/linux/src/local_cycle_tests.rs) run this path
with a response already waiting in a real mailbox. One test supplies
the wrong table on CPU 0's final readback during `Memory::run_pair`.
It checks that the kernel stops before collecting the worker's reply.
A separate successful run sends two frames with different PCs and TLS
values. Distinct timestamp sequences identify the two returned slices.
The verifier requires all five named tests.

This depends on the supplied table addresses and accurate timer,
register and translation adapters. The [worker proof](../exchange/README.md#returning-a-saved-frame)
separately checks the response publication. Neither proof shows that
the hardware completed a TLB invalidation, drained earlier accesses or
saved the right registers. A failed check is terminal in the kernel.

## Collecting a paired reply

A worker can stop while CPU 0 is still in user mode. Reading the
mailbox removes the response. A check after the read would be too
late to keep that response available.

[The dispatcher](../../kernel/linux/src/pair_bridge.rs) posts the
worker ticket, table and the frame held in the worker reservation.
It runs the local check before waiting for and collecting a response.
[The proof](bridge.rs) connects this same code to `issue_pair` and
`recover`. The reply can be ready at posting, arrive during the wait
or be missing. Its ticket, registers and timing record are independent
inputs.

| Observation | Mailbox after the step | Reservations left |
| --- | --- | --- |
| A local check failed | Unread, including an early reply | Both |
| CPU 0 withdrew, no reply supplied | Read attempted | Worker |
| CPU 0 withdrew, ticket mismatch | Wrong reply consumed | Worker |
| CPU 0 withdrew, exact reply | Reply consumed | None |

Only the last row returns successfully. CPU 0 keeps its own trap frame.
The worker keeps its original identity and root, with only its register
frame replaced. Both timing records retain their origin. In all three
failure cases the caller stops before either thread can edit the root.

The model checks calls to the engine. It assumes that the engine
publishes and collects what it is given, and that the CPU and table
identities are accurate. The [mailbox proof](../exchange/README.md)
checks a separate layer. Relating its atomic accesses to these calls
and proving the worker eventually returns are open.

## Installing the returned registers

[Memory::collect](../../kernel/linux/src/memory.rs) and the
[paired dispatcher](../../kernel/linux/src/pair_bridge.rs) both call
the linked `recover` method. Before releasing
a slot, it compares the saved CPU and task, execution principal, binding
slot and generation, and the owned root's slot and generation with the
receipt. The resulting check uses the stored reservation, the saved
context and the platform reply. Even if one saved value disagrees with
the others, refusal preserves the entire table, including the previous
registers. The kernel treats a completed but mismatched reply as fatal.

Success additionally requires the exact ticket at the source CPU and
any local withdrawal. Only the register frame is replaced. The recipient,
principal, binding and complete address space come from the same saved
entry. The [paired recovery check](proof.rs) tries one frame too early,
withdraws the matching local ticket, applies another frame, then tries
a duplicate. Only the second frame comes back with the original root.

The model projects the fields read from the context and represents the
register file and other space contents by opaque values. It assumes the
projection is accurate. It cannot tell whether a CPU saved every SIMD
register or loaded the page tables named by the software binding.

## Returning to a live thread

A valid ticket identifies a reservation. CPU 0 also needs to put its
contents back in the right task and VM slots. The worker never sees
the extra [recipient record](../../kernel/linux/src/recipient.rs).

The proof shares the two value transfers with the guest. The first
requires a selected owner, a thread and a root. Otherwise both slots
stay unchanged. The second checks the worker number, task index, TID,
leader index, PID, VM pool index and its generation. A missing or
different recipient, or either slot already occupied, returns the
entire pair and leaves both destinations alone. The kernel treats
a refusal as an internal error.

In [`worker_cycle`](proof.rs), the [selected identity](../selection/README.md)
must still agree after signal delivery. The CPU can change at placement.
The request copies the chosen CPU, slot, execution principal and translation
key. The same `issue_epoch` check runs before taking the pair and inside
`issue`. A changed observation, unavailable reservation or missing value
leaves both slots and the entire table unchanged in this composition.
In the running kernel a stale choice or busy CPU ends the turn. A failed
reservation after checking the live root and free CPU is an internal
error. This also stops the kernel before withdrawing either value if the
64-bit epoch is exhausted.

With a matching receipt, the same thread identity and root come back
with the supplied post-trap registers. Only the original recipient may
receive them. The previous active reservations remain intact, the
serial wait has cleared and the epoch has advanced once. A changed
recipient leaves the complete pair in the error result.

The composition assumes accurate projections of the task and context,
a live matching root and a single dispatcher. It models the linked
operations for one issue and exact receipt. The surrounding scheduler,
pair representation, MMU and capture of registers remain outside the
proof. [Hosted tests](../../kernel/linux/src/scheduler/worker_tests.rs)
exercise the actual scheduling path through a blocked pipe read and a
caught signal, stop, group exit, shared-root migration, reverse returns,
shutdown and reuse of both task and VM slots.
A [sole-owner exec](../../kernel/linux/src/process/tests.rs) also checks
that the new translation key invalidates the earlier choice even while
the principal and logical VM key stay unchanged.

## Shutdown

The [drain pass](proof.rs) is a finite client of the linked `sent`,
`accept` and `task` methods. It starts from any valid table and takes an
optional receipt per CPU. It allows missing, duplicated, misplaced and
stale receipts. It issues no work. While a local attachment exists,
even exact receipts leave the table untouched. Otherwise for each
worker with a matching receipt,
the output at that CPU is the original context. Every other reservation
survives unchanged, including any outside the reported online set.

The final scan of **all** CPU entries reports empty exactly when
each initially occupied worker was online, had no local attachment
and supplied its matching receipt. This is equivalent to every address-space slot being unreserved.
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
