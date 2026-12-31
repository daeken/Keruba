# Futex wake selection and publication

CPU 0 calls `wake_one` on the task table after checking each pending wait for
expiry. The kernel and Verus expand the same eligibility checks, bounded scan,
and result publication. The scan uses the 16 default or 32 Server task slots.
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

The model uses scalar tokens for the production identity equality classes, and
models the rest of the task with fields untouched by wake. The key construction
for VM generations, addresses and shared backing, timer expiry, enrollment
sequencing, CPU ownership, and the syscall's retry and wake-count behavior
remain caller obligations.

Run from the repository root with the [pinned Verus and Rust tools](../../docs/verification.md).

```sh
VERUS=/absolute/path/to/verus CARGO_BUILD_JOBS=2 python3 -B verification/futex-wake/verify.py
```

The runner checks both task limits, requires nine executable mutations to
violate the contracts in each limit, and runs the native futex tests for both
profiles. The default native suite exercises enrollment and wake through the
kernel, including timeout, masked FIFO, retry and thread-exit wake. Both
profiles exercise the production step on the real task array.
