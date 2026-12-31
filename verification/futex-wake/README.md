# Futex waits and wakes

The [syscall handler](../../kernel/linux/src/futex.rs) copies in the word
and optional timeout. The kernel and Verus use the same [wait types and
transitions](../../kernel/linux/src/futex/enrollment.rs). With an empty
wait slot, a changed word or a full sequence counter returns `EAGAIN`.
A deadline that has arrived returns `ETIMEDOUT`. These paths leave the
counter and slot alone. Success advances the counter by one without
wrapping and installs a pending wait. Two successful enrollments through
the same counter get strictly increasing sequence numbers.

A relative wait records its deadline once, saturating at the largest
representable timestamp. An absolute realtime wait compares against
monotonic time plus the supplied offset. Retrying a pending wait leaves
it unchanged until its deadline. A recorded success or timeout takes
precedence over all later clock samples. Retry consumes the result and
clears the slot. Cancellation clears the slot and reports whether the
original wait was untimed or absolute. The signal path decides whether
to restart the syscall.

## Selecting a waiter

CPU 0 samples the clock once per wake. The kernel and Verus expand the
same expiry sweep, eligibility checks, bounded scan, result publication
and wake loop. The scan uses the 16 default or 32 Server task slots.
[Wake caller](../../kernel/linux/src/futex.rs),
[shared source](../../kernel/linux/src/futex/selection.rs).

For one invocation, any occupied slot is eligible exactly when the supplied
identity matches, its bitset overlaps the wake mask, and its result is empty.
The returned slot has the lowest enrollment sequence of all eligible waits,
with the first slot breaking ties. The scan returns no selection exactly when
the eligible set is empty. On success, the chosen wait's result becomes
`Some(Ok(0))`. Its other fields and all other slots are preserved. A failed
selection preserves the table. A two-call client checks that the step cannot
complete the same slot twice without an intervening table edit. [Proof](proof.rs).

## Completing a batch

The sweep checks all slots against the same clock. This includes
unrelated keys. It preserves any previously published result. The wake
loop then changes exactly the smaller of the requested limit and the
number of still eligible slots. Every changed slot gets success once.
Every slot that changes precedes every eligible slot left waiting, in
sequence order with the same tie break. The proof counts distinct
changes by comparing the final table with the table after expiry.

The model uses scalar tokens for the production identity equality classes, and
models the rest of the task with fields untouched by wake. The key construction
for VM generations, addresses and shared backing remains a caller
obligation. A client in the proof composes wake with a retry after
an arbitrary clock change and checks that it consumes success once.
The proof assumes that CPU 0 owns the slot and counter, the supplied
word and clock observations are correct, and no intervening write or
wake occurs during enrollment. It does not establish these assumptions,
the syscall's decoding of its arguments, or signal, exit and robust-list ordering.

Run from the repository root with the [pinned Verus and Rust tools](../../docs/verification.md).

```sh
VERUS=/absolute/path/to/verus CARGO_BUILD_JOBS=2 python3 -B verification/futex-wake/verify.py
```

The runner checks both task limits, requires 29 executable mutations to
violate the contracts in each limit, and runs the native futex tests for both
profiles. The default native suite exercises enrollment and wake through the
kernel, including timeout, masked FIFO, retry and thread-exit wake. Both
profiles exercise the production step on the real task array and check
the counter and time boundaries, cancellation and completion precedence.
