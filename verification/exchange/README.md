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

The runner requires successful verification with `--no-cheating`. It then
checks that twelve edits to the shared bodies and five to the checked
adapters fail verification in temporary copies, including substitutions
that keep the phase and cell initialization intact. A compile error alone
does not count. Native tests use the kernel atomics and cell. They compete
for each phase from six threads, abandon one request and round trip 8,192
multiword packets across two threads.

## Assumptions

The [Verus atomic invariant](https://github.com/verus-lang/verus/blob/d8ac11accc6e2977d3f2b528d81cca437b47f18f/source/vstd/atomic_ghost.rs)
and [permissioned cell](https://github.com/verus-lang/verus/blob/d8ac11accc6e2977d3f2b528d81cca437b47f18f/source/vstd/cell/pcell_maybe_uninit.rs)
model the kernel's sequentially consistent `AtomicUsize` operations and
moves through `UnsafeCell<MaybeUninit<T>>`. Their correspondence, the
unsafe `Sync` implementation and the target's memory behavior remain
trusted. The proof checks permitted access, publication and the value
carried by each transfer. Worker execution, progress, the relation between
a request and its response, and translation invalidation before return
remain outside the proof. The separate boot and stop channel, wakeups and
the scheduler's use of this protocol remain in
[`PO-M4-SMP`](../inventory.json).
