# Default pthread scheduling policy

Ubuntu Base case `01 policy-other` checks `SCHED_OTHER` with priority
zero. It runs at any guest CPU count and assumes the initial thread uses
`SCHED_OTHER` with room to raise its nice value by one.

| Step | Guest checks |
| --- | --- |
| 01 | `pthread_getschedparam` reports the default policy for the leader and a live sibling. Raw `sched_getscheduler` and `sched_getparam` agree for TID zero and both explicit TIDs. |
| 02 | Raising the sibling's nice value leaves the leader's nice value alone and preserves both threads' policy and scheduler priority. The sibling repeats the raw queries from its own context. |
| 03 | Raw `sched_setparam` accepts priority zero and `sched_setscheduler` accepts `SCHED_OTHER` with priority zero. Both reject a nonzero priority with `EINVAL`. The threads keep their niceness. |
| 04 | The four raw policy operations report `ESRCH` for the sibling's TID after join and kernel retirement. |
| 05 | A pthread created with `PTHREAD_EXPLICIT_SCHED`, `SCHED_OTHER` and priority zero observes that policy in the child. |

Barriers keep the sibling alive while the leader queries and changes its
settings. The test waits for Linux to retire the TID after join. A
20-second guest alarm bounds the case. The checks use scheduler state
and run without a parallelism requirement.

Case `02 policy-arguments` queries Linux priority ranges without
selecting other policies. It checks error ordering for negative and
missing TIDs, null parameters and a private page with no access. A
four-byte unaligned parameter has sentinel bytes on either side.

The [implementation](../../kernel/linux/src/system/policy.rs) supports
`SCHED_OTHER` with priority zero. A valid real-time range describes
the Linux API. Keruba does not provide real-time scheduling.

Use [the thread runner](../threads/README.md#run-the-thread-gate) with
`compat/thread-policy/pthread.c`. Check a single guest log with
`python3 -B compat/thread-policy/check.py path/to/serial.bin`.

## Recorded boots

On each architecture, Linux and Keruba booted the same Ubuntu Base
disk with one and four CPUs. Both cases [failed at the first query](../results/thread-policy-20270101/initial.json)
on `e7c85ad`. Both then [passed on Linux and Keruba](../results/thread-policy-20270101/policy.json)
at `10aebf8`. All four failing boots shut down cleanly.

From the repository root, replay the matches and the earlier failures with

```sh
python3 -B compat/threads/record.py review --suite policy
python3 -B -m unittest compat.threads.test_first_runs
```
