# Futex wake with an atomic update

These Ubuntu Base cases use glibc and 32-bit futex words in writable memory.

| Case | Guest checks |
| --- | --- |
| `01 wake-op-arithmetic` | Zero wake limits still apply SET, ADD, OR, AND-NOT and XOR to the second word. The probe checks signed immediates, 32-bit wraparound and a shifted operand. |
| `02 wake-op-two-queues` | The first wake is unconditional. A false comparison leaves the second waiter queued. A true comparison wakes both and uses the old value of the second word. Separate calls check a negative old word and a negative comparison operand. |
| `03 wake-op-same-queue` | Two one-waiter wake limits release two waiters from one queue. The probe checks a private futex at one address and a shared futex accessed through two aliases of one memfd offset. |
| `04 wake-op-order` | An unsupported arithmetic operation leaves the word unchanged. An unsupported comparison returns after the update. Neither wakes a waiter. A final call with zero limits releases one match on each queue. |

The queue cases pin the caller and waiters to the first allowed CPU. A
successful requeue from staging confirms each waiter is on the intended
queue before the wake operation. Waits, enrollment, and joins are bounded
and a 20-second guest alarm bounds each case.

Use the Ubuntu Base fixture with cases `01 02 03 04`. Run `check.py` on the
saved Linux and Keruba serial files to verify the ordered observations.

Build with the [pinned toolchains](../threads/README.md#run-the-ubuntu-base-comparison).
Select `--probe wake-op` in `compat/threads/build.py`. Use one and four
CPUs on both architectures. The caller and waiters use the same allowed
CPU for the queue cases, including on a four-CPU machine.

## First results

All four cases [failed on the earlier Server candidate](../results/thread-wake-op-20270101/initial.json)
at `4860947`. In the first three cases the system call returned
`ENOSYS`. In the last case both unsupported selectors returned that
error, but the second word was still 5 where the comparison required 8.

[Eight matching boots](../results/thread-wake-op-20270101/wake-op.json)
used the same fixture on Linux 6.12.121 and the
[implementation at `46aa634`](https://github.com/daeken/Keruba/commit/46aa634ba54e7c51e8b62651421089618e52a316).
The probes passed on Arm TCG and x86-64 KVM at one and four CPUs.
The [linked proof](https://github.com/daeken/Keruba/blob/1b81ca5605b33fd6f0aa389e3e240ffa238ca3f0/verification/futex-wake/README.md#updating-a-word-and-waking-two-queues)
checks the requested store and both wake batches. It assumes that no
other CPU can access the word in the middle of the operation.

```sh
python3 -B compat/threads/record.py review --suite wake-op
python3 -B -m unittest compat.threads.test_first_runs.InitialComparisonTests
```
