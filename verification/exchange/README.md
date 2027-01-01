# Ownership of an SMP mailbox

Each secondary has one [exchange](../../kernel/linux/src/exchange.rs).
CPU 0 posts an execution packet. The secondary takes it, updates the
registers and timing, and publishes a response. CPU 0 collects it before
posting another packet. [Reservation matching](../handoff/README.md)
decides whether the returned ticket permits further progress.

Run the [pinned verifier](../../docs/verification.md) with

```sh
VERUS=/absolute/path/to/verus python3 -B verification/exchange/verify.py
```

## Ownership rule

The [proof](proof.rs) attaches a linear permission for one particular
cell to its atomic state. A successful compare and exchange changes a
published phase to `HELD` and transfers that permission into a private
permit. A preliminary load is only a polling hint. No caller can take a
second permission while the first is out. At release, exclusivity of the
permission implies that the atomic must still hold `HELD`.

| Published phase claimed | Initial cell | Operation by the owner | Next publication |
| --- | --- | --- | --- |
| `EMPTY` | Uninitialized | Move in the request | `REQUEST` |
| `REQUEST` | Initialized | Take the request, run, move back a response | `RESPONSE` |
| `RESPONSE` | Initialized | Move out the response | `EMPTY` |

The image and Verus expand the same bodies for claiming, posting,
beginning, finishing and collecting. The atomic invariant and the
contracts on the permit operations require the right initialization on
both sides of every transfer. A successful begin hands the worker an
uninitialized cell and the sole right to publish a response. Finishing
consumes that right. Abandoning the work leaves the exchange held.

## Payload identity

The invariant records a ghost value alongside the cell permission at the
atomic publication. While a request or response is published, that value
equals the initialized cell's contents. The successful compare and exchange
captures the value and the permission from the same publication. `post`
records its input before moving it into the cell, and `begin` checks its
returned value against the claimed request. `finish` records the current
`Work` value before moving it into the cell, and `collect` checks the value
it returns against the claimed response before releasing the empty slot.
This works for arbitrary `T` without copying the payload. The snapshots
erase to unit in the kernel.

## Returning a saved frame

The kernel and Verus also expand the same [worker loop body](../../kernel/linux/src/worker_cycle.rs).
[The device model](cycle.rs) supplies arbitrary samples for the active page
table after each switch, the saved registers, the trap kind and three
clock readings. Its phases enforce the order of the calls. Given the
just-claimed packet and a fresh engine, the worker must

1. Check the secondary CPU number, the ticket, a distinct user table and
   the initial idle table. Request that user table and check the result.
2. Arm the timer, sample the start, enter with the claimed register image
   and sample the end. Acknowledge exactly the interrupt case.
3. Stop the timer, request the idle table and check it before taking the
   release sample and publishing the response.

On success the response carries the original ticket and table, the
registers returned by user entry, the trap kind and all three samples
in order. The proof uses the actual exchange operation. Its ghost
receipt identifies the cell and value published by this call, even if
CPU 0 immediately collects them. That receipt takes no space in the image.
If any check fails, no response is published. The worker stops with
the slot held. Recovery from such a failure is outside this protocol.

## Checks

The runner requires successful verification with `--no-cheating`.
Seventeen edits exercise the original cell and atomic checks. Another
25 change worker admission, entry, withdrawal or publication. Each must
fail a proof obligation in a temporary copy. A compile error alone does
not count. Three native tests compete for each phase from six threads,
abandon one request and round trip 8,192 multiword packets across two
threads. [Four more](../../kernel/linux/src/worker_cycle_tests.rs)
exercise rejected packets, failed switches in each direction and exact
returns from interrupts and system calls using the hosted engine.

## Assumptions

The [Verus atomic invariant](https://github.com/verus-lang/verus/blob/d8ac11accc6e2977d3f2b528d81cca437b47f18f/source/vstd/atomic_ghost.rs)
and [permissioned cell](https://github.com/verus-lang/verus/blob/d8ac11accc6e2977d3f2b528d81cca437b47f18f/source/vstd/cell/pcell_maybe_uninit.rs)
model the kernel's sequentially consistent `AtomicUsize` operations and
moves through `UnsafeCell<MaybeUninit<T>>`. Their correspondence, the
unsafe `Sync` implementation and the target's memory behavior remain
trusted. On Arm the worker observes its first root descriptor. On x86-64
it reads CR3. The platform must make these observations accurate and
implement the modeled timer, register and switch operations. A matching
idle value cannot establish that old translations were invalidated or
that all earlier accesses finished. The proof gives no clock accuracy,
progress or assembly guarantee. CPU 0's local entry, the separate boot
and stop channel, wakeups and the scheduler's use of the protocol remain
in [`PO-M4-SMP`](../inventory.json).
