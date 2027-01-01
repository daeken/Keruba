# Which threads still own a process?

A leader can exit while a worker keeps the process alive. Its process ID
and original task slot stay reserved until the process is reaped. If the
worker calls `exec`, it takes that slot and releases its previous one.
Counting threads alone would miss a mistake that leaves the old slot
occupied instead.

Both guests use the [same membership word](../../kernel/linux/src/process/members.rs).
One bit represents one live task slot in the group. A build-time assertion
limits the task table to 32 slots. The word belongs to one process lifetime.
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
- The comparison loop checks all 32 bits. A set bit beyond the end of the
  supplied slice is a mismatch. Slices longer than 32 are rejected.

The composition checks relate the word to a sequence with one Boolean
per task. Given a stable projection of one group and a live caller,
`collapse` walks the slots in order. Each sibling withdrawal leaves at
least the caller alive. At the end the caller can take the leader's slot,
even when that leader had already exited.

## Where the proof stops

`collapse` is a proof harness. The real [sibling retirement loop](../../kernel/linux/src/process/threads.rs)
also cancels waits, updates procfs and releases resources. Its choice of
tasks, the PID and slot reservation, serialization, movement of the saved
context and those cleanup effects still require integration proofs.
The proof assumes an accurate, stable projection. It does not establish
the scheduler's behavior, the population count reported through procfs
or a correspondence between the guest binary and the Rust source.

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
each of 16 single changes to the implementation. It then runs the hosted
process tests, including every ordered pair of slots, same-count mismatches
and a worker replacing a departed leader while another group stays live.
