# Process limits across thread and image changes

A program can ask for less stack space before it starts another program.
On Ubuntu, glibc reads that limit at startup to size new pthread stacks.
At [`7ca4d76`](../results/thread-limits-20270101/limits.json) the same
six cases passed on Linux and Keruba with Ubuntu Base 26.04.1 on
AArch64 and x86-64, each with one and four CPUs.

| Case | Observation |
| --- | --- |
| 01 `limits-self` | Read the data limit, lower and restore the stack limit, and check the previous values and invalid update. |
| 02 `limits-siblings` | A worker lowers the soft limit. Its sibling addresses the worker by TID to raise it. Both see the change. |
| 03 `limits-fork` | A child forked by the worker inherits the limits and changes its copy independently. |
| 04 `limits-exec` | A worker sets 192 KiB and replaces the image. Both the new glibc default and the stack of a real thread created without attributes are 192 KiB, even after another limit change. |
| 05 `limits-leader` | A worker joins its departed leader and still updates the live file limit by PID. |
| 06 `limits-wait` | The parent can query and update a child's limits between `waitid(WNOWAIT)` and `waitpid`. After reaping, the same query returns `ESRCH`. |

The [earlier four-CPU runs](../results/thread-limits-20270101/initial.json)
used the same test images. At `5e3a5b3` x86-64 failed all six. Changing
the stack and data limits in `0740458` fixed 01–04 on both architectures.
Cases 05 and 06 still returned `ESRCH` from file limit operations. The
descriptor table had already been released by the thread being queried.
The initial fix followed a surviving sibling's table and saved the limit
on final close. A thread can also request its own descriptor table with
`close_range(CLOSE_RANGE_UNSHARE)`. Closing one such table can happen
while other threads are still running.

Keruba now keeps `RLIMIT_NOFILE` on the process until wait reaps it.
All live tables in that process use the same limit for allocation.
[Hosted tests](../../kernel/linux/src/process/tests/limits.rs) split the
table, change the limit through different thread IDs and exercise fork,
exec and both exit orders. The six archived guest cases above predate
these additional checks.

Keruba still caps the initial stack at 512 KiB. A soft limit takes effect
at the next exec. Existing mappings stay in place. The new stack must
fit the initial argument and auxiliary vectors, or exec fails with
`E2BIG` before retiring any siblings. The allocation rounds up to full
pages. `RLIMIT_DATA` reports no separate quota. Setting a finite data
limit is unsupported. The fixed heap, address space and frame pool
continue to bound allocations.

## Reproduce

```sh
python3 -B -m unittest compat.threads.test_limits
python3 -B compat/threads/record.py review --suite limits
python3 -B compat/threads/build.py all --probe limits --out target/integration/limits
```

Use the [Ubuntu Base comparison](../threads/README.md#run-the-ubuntu-base-comparison)
with the resulting binaries and `--cases 01 02 03 04 05 06`. The
[thread gate](../threads/README.md#run-the-thread-gate) includes these
cases starting with version 6. The earlier failures stay outside its
pass count.
