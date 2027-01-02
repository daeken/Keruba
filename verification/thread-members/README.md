# Which threads still own a process?

A leader can exit while a worker keeps the process alive. Its process ID
and original task slot stay reserved until the process is reaped. If the
worker calls `exec`, it takes that slot and releases its previous one.
Counting threads alone would miss a mistake that leaves the old slot
occupied instead.

Both guests use the [same membership word](../../kernel/linux/src/process/members.rs).
One bit represents one live task slot in the group. A build-time assertion
limits the task table to 64 slots. The word belongs to one process lifetime.
The [process table](../../kernel/linux/src/process/group.rs) supplies the
slot and PID that identify the group.

## What Verus checks

The guest and [proof](proof.rs) expand the same bodies for constructing an
empty set, testing emptiness, joining, retiring, testing for a sole owner,
promoting a survivor and comparing against a slice of live slots.

- Inserting a leader into a vacant group gives it exactly one member.
  Joining an occupied slot or retiring an absent one fails. A successful
  change preserves every other slot. Out-of-range indices fail.
- Testing for a sole member before withdrawing it gives the same answer
  as testing for an empty set afterwards, provided that member was live.
- Promotion succeeds only for the sole survivor and a valid destination.
  Moving it to its own slot preserves the word. Moving to another slot
  clears the old one and leaves only the destination occupied.
- The comparison loop checks all 64 bits. A set bit beyond the end of the
  supplied slice is a mismatch. Slices longer than 64 are rejected.

## Retiring siblings

Group exit and `exec` use the same [two loops](../../kernel/linux/src/process/members.rs).
The kernel takes a snapshot of which slots are live in the caller's
group. The walk compares that projection against the entire member
word and checks the caller before requesting any changes. An invalid
projection or an absent caller leaves the adapter untouched.

The first loop requests cancellation for every active slot exactly once,
including the caller. This order matters when the kernel clears a thread
ID or releases a robust mutex. A sibling that will never resume should
not take the wake meant for a surviving waiter.

The second loop requests retirement of each active sibling exactly once.
It passes the precise membership expected after each removal. At least
the caller is still present, even if the original leader exited earlier.
The [kernel adapter](../../kernel/linux/src/process/threads.rs) compares
the actual word after cleanup with that prediction. The `collapse`
harness composes this walk with promotion into the reserved leader slot.

## Where the proof stops

The verifier tracks two Boolean sequences for a fresh invocation. One
marks slots awaiting retirement and the other records cancellation
requests. The callback contracts permit only one cancellation per active
slot and require all active slots to have been visited before any
retirement. They describe the requests the kernel makes. They do not
verify the code that clears the wait or disposes of a task. The snapshot,
the group identity, the reservation of the leader slot, serialization and
the physical move of a surviving context still require integration proofs.

The [hosted tests](../../kernel/linux/src/process/tests/siblings.rs)
cover sparse slots, a stopped thread, private and shared tables and a
departed leader. One test leaves a `vfork` child waiting in a different
group on the same word as the caller and one sibling. The child receives
the wake when a different sibling clears its TID. Another swaps two
membership bits and checks that even the caller's wait remains untouched.

[Shutdown](../../kernel/linux/src/process.rs) compares the live task table
with each occupied process and checks the [resource pools](../resource-lifetime/README.md)
separately. [Detaching a thread](../resource-lifetime/README.md#detaching-a-thread)
composes this membership removal with the actual context and both keys.
The caller still supplies the task fields and the correct process.
The end-to-end lifetime obligation remains open under `PO-M4-THREADS`.

## Reproduce

Use the [pinned verifier](../../docs/verification.md#running-the-proof-and-host-checks)
from the repository root.

```sh
python3 -B verification/thread-members/verify.py
```

The runner checks the original code and requires a contract failure for
each of 29 single changes to the implementation. It then runs the hosted
process tests, including every ordered pair of 64 slots, smaller task tables, same-count mismatches
and a worker replacing a departed leader while another group stays live.
