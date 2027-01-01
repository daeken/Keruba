# Typed single-word futex calls

These Ubuntu Base cases exercise the native Linux `futex_wait`,
`futex_wake`, and `futex_requeue` calls on writable 32-bit futex words.

| Case | Guest checks |
| --- | --- |
| `01 futex2-private` | A zero wake limit and disjoint masks keep two private waiters queued. A typed wake releases a legacy bitset waiter and a legacy bitset wake releases a typed waiter. |
| `02 futex2-shared` | A private wake leaves a shared waiter queued. A typed shared wake reaches the waiter across two aliases of one memfd offset and the waiter reads the published value. |
| `03 futex2-requeue` | A changed source comparison returns `EAGAIN`. A matching call wakes one waiter and moves another. The moved waiter keeps its wake mask. |
| `04 futex2-deadlines` | A changed expected value returns `EAGAIN`. Absolute monotonic and realtime deadlines sampled before the calls return `ETIMEDOUT` on matching words. |
| `05 futex2-arguments` | Check sizes, masks, clock selection, matching scope and reserved fields. The destination descriptor must fit but its value need not match. |
| `06 futex2-signals` | Under `SA_RESTART` both timed and untimed waits recheck the word. Both return `EINTR` without restart. Neither leaves a waiter behind. |

The queue cases pin the caller and waiters to the first allowed CPU. A
successful legacy requeue from staging confirms each waiter is on its
intended queue before the operation under test. Enrollment, timed waits
and joins have six-second bounds. A 20-second alarm bounds each case.
The requeue case treats either waiter as eligible to move.

The local UAPI declares syscall numbers 454 through 456 for x86-64
and AArch64. The fixture uses the exported `struct futex_waitv` for the
two requeue descriptors. The ordinary private requeue sets each to
`FUTEX2_SIZE_U32 | FUTEX2_PRIVATE`, with zero call flags. Linux compares
the first word and returns the total number of waiters woken or moved.
The last case changes the original word before sending the signal so a
restarted wait can be distinguished from an interrupted one.

Our first version expected a timed wait to report `EINTR` even under
`SA_RESTART`, like the [older futex interface](../thread-interrupt/README.md).
All four Linux controls returned `EAGAIN` instead. The current test
checks both signal settings and both deadline choices explicitly.

Use the [Ubuntu Base fixture](../threads/README.md#run-the-ubuntu-base-comparison)
and choose `--probe futex2` in `compat/threads/build.py`. Select cases
`01 02 03 04 05 06` on one and four CPUs. Run `check.py` on the saved
serial output to verify the complete ordered observations.

## What changed

The [original Linux runs](../results/thread-futex2-20270101/expectation.json)
exposed an incorrect assumption in case 06. They used an earlier test
binary. The following comparisons all use the corrected binary on each
architecture. The numbers count passing cases per guest. Each result
held on one and four CPUs in both Arm TCG and x86-64 KVM.

| Guest | Cases passed | Observation |
| --- | --- | --- |
| [Keruba before support](../results/thread-futex2-20270101/initial.json) at `276814f` | 0/6 | Each case encountered `ENOSYS`. |
| [First implementation](../results/thread-futex2-20270101/restart.json) at `36e8909` | 5/6 | The timed wait still returned `EINTR` with restart enabled. |
| [Linux 6.12.121 and Keruba](../results/thread-futex2-20270101/futex2.json) at [`c46d51a`](https://github.com/daeken/Keruba/commit/c46d51a8407ad13e8dcf17011c4c30b1554ef459) | 6/6 | Both restarted waits returned `EAGAIN` after the value changed. |

The results cover 32-bit words. Vector waits, NUMA placement and
priority inheritance remain outside this comparison.

```sh
python3 -B compat/threads/record.py review --suite futex2
python3 -B -m unittest compat.threads.test_first_runs.InitialComparisonTests
```
