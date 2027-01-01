# Two threads filtering one image

This test asks whether two threads in one process can run **during the
same computation**. The [first three paired cases](../thread-pair/README.md)
linked kernel intervals to worker IDs. This test also checks when each
worker started and finished the calculation.

Two glibc pthreads split a 128 × 128 image horizontally. Each reads a
shared input with a one-pixel border and writes its own output stripe.
The parent checks all 16,384 outputs using an independent calculation.
It composes the filter's affine update by repeated doubling. Each
worker instead performs 4,096 updates per pixel, or 33,554,432 updates
per stripe. The test also checks TLS, the one-CPU affinity of each
worker, publication after a barrier and both join results.

## What we measured

Each worker reads `CLOCK_MONOTONIC` immediately before and after
filtering. On Keruba this uses the same clock as the kernel's paired
entry measurements. The [checker](check.py) selects the recorded
intervals for the two exact TIDs on CPU 0 and the last online CPU.
It takes the latest of **four starts** and the earliest of **four
ends** from the user windows and the kernel intervals. The difference
must be positive. A single-CPU control must have no paired entries.
The clock includes time when a thread is off CPU, so overlapping
clock readings alone cannot establish concurrent execution.

[All 24 first boots](../results/thread-phase-20270101/report.json)
passed. Linux 6.12.121 and Keruba at `e849168` supplied the functional
controls. The instrumented Keruba build at `dd8b091` produced the
following intersections in guest nanoseconds.

| CPUs | Worker CPUs | AArch64 TCG | x86-64 KVM |
| ---: | --- | ---: | ---: |
| 1 | 0 and 0 | No pairs | No pairs |
| 2 | 0 and 1 | 2,033,792 | 2,002,103 |
| 3 | 0 and 2 | 2,069,632 | 2,003,496 |
| 4 | 0 and 3 | 2,037,072 | 2,002,719 |

The kernel keeps its largest overlap per pair. A run could fail this
check if that sample fell outside the work windows, even if another
sample would have qualified. Each result describes one guest interval.
It gives no speedup estimate or count of host instructions running at
the same instant. QEMU schedules the virtual CPUs.

## With pairing enabled by default on Server

The [next 24 boots](../results/thread-phase-server-20270101/report.json)
used the same program and input images. Linux, the ordinary Server
candidate at `4860947` and a measured build from the same revision
each ran once per CPU count. Every parent checked all 16,384 pixels.
The ordinary Server build printed no timing records. Here are the
intersections from the measured build, in guest nanoseconds.

| CPUs | Worker CPUs | AArch64 TCG | x86-64 KVM |
| ---: | --- | ---: | ---: |
| 1 | 0 and 0 | No pairs | No pairs |
| 2 | 0 and 1 | 2,024,320 | 2,003,028 |
| 3 | 0 and 2 | 2,033,968 | 2,002,616 |
| 4 | 0 and 3 | 2,047,840 | 2,006,187 |

All three Arm boots with one CPU used `tcg,thread=single`. The nine
Arm boots with two to four CPUs used `tcg,thread=multi`. All twelve
x86-64 boots used KVM. These settings come from the launch arguments
in the record above.

The recorded intervals show that the two workers ran together in the
instrumented guest. The ordinary build checks the result and lifecycle.

## Replay and reproduce

```sh
python3 -B compat/thread-phase/archive.py
python3 -B compat/thread-phase/archive.py --server
python3 -B -m unittest discover -s compat/thread-phase
```

The archive contains serial logs, normalized QEMU commands and hashes.
Only the Linux build account in each banner is redacted. The replay
checks the boot, test status, paired timing records where requested,
return of the workers and shutdown. These captures are separate from
the standard [thread comparison](../threads/README.md).

To run fresh guests, use the [paired build instructions](../thread-pair/README.md#reproduce)
with a fresh directory, `--probe phase` and only `--cases 01`.
After each Linux and instrumented Keruba boot, use the phase checker.

```sh
python3 -B compat/thread-phase/check.py "$linux/serial.bin" \
    --system linux --arch "$arch" --cpus "$cpus"
python3 -B compat/thread-phase/check.py "$keruba/serial.bin" \
    --system keruba --arch "$arch" --cpus "$cpus" --require-pairs
```

Omit `--require-pairs` for a functional run without timing records.
