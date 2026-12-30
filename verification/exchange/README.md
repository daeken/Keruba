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

The runner requires successful verification with `--no-cheating`. It then
checks that nine edits to the shared bodies and four to the checked
adapters fail verification in temporary copies. A compile error alone
does not count. Native tests use the kernel atomics and cell. They
compete for each phase from six threads, abandon one request and round
trip 8,192 multiword packets across two threads.

## Assumptions

The [Verus atomic invariant](https://github.com/verus-lang/verus/blob/d8ac11accc6e2977d3f2b528d81cca437b47f18f/source/vstd/atomic_ghost.rs)
and [permissioned cell](https://github.com/verus-lang/verus/blob/d8ac11accc6e2977d3f2b528d81cca437b47f18f/source/vstd/cell/pcell_maybe_uninit.rs)
model the kernel's sequentially consistent `AtomicUsize` operations and
moves through `UnsafeCell<MaybeUninit<T>>`. Their correspondence, the
unsafe `Sync` implementation and the target's memory behavior remain
trusted. The proof checks permitted access and publication. It does
not prove that a caller eventually acts, that a packet is unchanged
during execution, or that a CPU invalidated a translation before
returning the packet. The separate boot and stop channel, wakeups and
the scheduler's use of this protocol remain in
[`PO-M4-SMP`](../inventory.json).
