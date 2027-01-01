# CPU interval timers across pthreads

These Ubuntu Base cases use glibc and run at any guest CPU count.

| Case | Guest checks |
| --- | --- |
| `01 itimer-virtual` | `ITIMER_VIRTUAL` stays armed during a sleep longer than the original CPU budget. A sibling consumes user CPU time and receives `SIGVTALRM` from a one-shot timer and twice from a periodic timer. Both threads observe the disarm. |
| `02 itimer-prof` | The same sequence with `ITIMER_PROF` and `SIGPROF`. |
| `03 itimer-fork` | The leader queries both timers armed by its sibling. A fork child starts with both timers off. The parent keeps both timers, then the two threads disarm them independently. |

The leader and armer block the timer signals. Only the consumer unblocks
its timer signal. Its handler assigns a `volatile sig_atomic_t` flag and
the consumer resets the flag with the signal blocked. The leader waits
for both workers. The checks allow signal coalescing and avoid comparing
measured CPU time or timer tick sizes. A 30-second wall-clock alarm bounds
each case.

Use the [pinned Ubuntu Base fixtures](../threads/fixtures.md) for Linux
and Keruba comparisons. The checker accepts saved serial output or native
program output. Use `--cases` when running only part of the fixture.

```sh
python3 -B compat/thread-itimer/check.py linux/serial.bin keruba/serial.bin
python3 -B -m unittest discover -s compat/thread-itimer
```

## Recorded boots

The [first four Keruba runs](../results/thread-itimer-20270101/initial.json)
at `10aebf8` stopped at the first `setitimer` in each case. Linux and
[Keruba at `3f5626e`](../results/thread-itimer-20270101/itimer.json)
then matched on both architectures at one and four CPUs. Replay the
eight successful boots and the original four failures from the project
root with

```sh
python3 -B compat/threads/record.py review --suite itimer
python3 -B -m unittest compat.threads.test_first_runs
```
