# Placing pthreads on CPUs

These six glibc cases use an Ubuntu Base disk. Each case reads the
initial mask. At one CPU it expects CPU 0. At four it expects CPUs 0
through 3. Once pinned, a thread checks its mask, `sched_getcpu()`
and the raw `getcpu` result. The serial record includes the observed
CPU count for each case.

| Case | What has to happen |
| --- | --- |
| 01 `affinity-self` | Reject empty and offline-only masks. Move through eight placements, yield and verify the CPU and TLS each time. |
| 02 `affinity-create` | Start with the parent mask or an explicit creation attribute. Changing the child mask leaves the parent alone. |
| 03 `affinity-cond` | A sibling changes the mask between condition waits. The waiter resumes on the selected CPU eight times. |
| 04 `affinity-busy` | Exchange eight requests between two busy loops. The parent stays on CPU 0. The child has to run on the selected CPU after each change. |
| 05 `affinity-signal` | Run a directed signal handler and return from `sigsuspend` with the worker's own TLS on the chosen CPU. |
| 06 `affinity-exec` | A worker replaces the program. It takes the leader's TID and keeps its own mask. The waiting parent stays on CPU 0. |

At `5e3a5b3`, [all eight boots](../results/thread-affinity-20270101/affinity.json)
passed on AArch64 and x86-64 at one and four CPUs under Ubuntu Base.
Both Linux 6.12.121 and Keruba ran the same executable and disk bytes
for a given architecture. The guest commands and all six results matched.
Run `python3 -B compat/threads/record.py review --suite affinity` to
check the retained bytes offline.

## A timer can consume a turn

The [original x86-64 captures](../results/thread-stall-20270101/manifest.json)
show case 04 reaching its 45-second alarm with a successful QEMU shutdown.
The [first run](../results/thread-stall-20270101/3ec4cdc.serial.bin)
passed the other five cases. A [repeat of 04](../results/thread-stall-20270101/43a679c.serial.bin)
on the previous build reported 21,812 timer returns on CPU 0 and 21,801
on CPU 1. CPUs 2 and 3 never ran. The same case passed on a single CPU
and on Arm with four CPUs.

On x86, CPU 0's timer could expire while it waited for the worker's
quantum to end. An interrupt already pending on the local APIC could
then end the next user entry before the waiting thread made progress.
The scheduler now stops that timer for the duration of a synchronous
worker wait. The next local entry or idle wait arms it again. With
this change, the isolated case passed with 42 timer returns on CPU 0.
Five more four-CPU runs passed all six cases. Timer latency and context-switch counts can vary between runs.

The program uses a mutex and condition variable for case 03 and C11
release/acquire operations for case 04. The spin loops contain no
voluntary yield. A signal can be pending before `sigsuspend` in case
05. The test checks delivery and resumption on the chosen CPU without
requiring a particular order between entry and signal generation.

## Reproduce

Use the [pinned compiler and disk inputs](../threads/fixtures.md)
from the repository root. Choose a new output directory.

```sh
out=target/thread-affinity
python3 -B compat/threads/build.py all --probe affinity --out "$out"
python3 -B compat/threads/base.py create aarch64 "$out/arm64" --binary "$out/pthread-arm64"
python3 -B compat/threads/base.py create x86_64 "$out/amd64" --binary "$out/pthread-amd64"
python3 -B -m unittest compat.threads.test_affinity
```

Use the [paired boot commands](../threads/README.md#run-the-ubuntu-base-comparison)
with `--cases 01 02 03 04 05 06` on each fixture. Use `--cases 04`
to isolate the two busy loops. The unit test retains the two failing
observations separately from any successful run.
