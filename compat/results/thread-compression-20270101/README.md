# Python compression on Ubuntu Server

[The program](../../thread-compression/guest.py) runs under the distribution's
CPython. Each worker compresses a different 1.5 MiB buffer. The parent
joins both threads, decompresses the two results and checks all the bytes.
The workers reported compressed lengths of 1,040,862 and 1,040,655 bytes
on both architectures.

## First observations

On four CPUs, we ran Linux, a standard Server candidate and a separate
Keruba build with timing records. With `7609437` all six boots completed
the workload. **Both comparisons failed.** Neither instrumented boot
recorded even one paired slice. Seeing two live Python threads or
intersecting wall clock times alone would have missed that.

The first scheduler allowed pairs only on the unweighted path. Ubuntu
had tasks with different nice values, so it used weighted selection. In
`203fcd0` the scheduler can propose the next weighted turn without
spending the credit until both entries fit. A second turn for the same
thread still runs alone.

| Four CPUs | First paired slices | Pilot slices for these two TIDs | Pilot overlap inside both calls |
| --- | ---: | ---: | ---: |
| AArch64 TCG | 0 | 110 | 2,262,880 ns |
| x86-64 KVM | 0 | 24 | 2,003,206 ns |

The two pilot boots used only the instrumented image. Counts refer to
the two native thread IDs. The interval is the intersection of one
recorded pair with both calls. It tells us when the threads ran together.
It cannot quantify speedup.

## Replay

```sh
python3 -B compat/thread-compression/archive.py
python3 -B -m unittest discover -s compat/thread-compression
```

The [index](index.json) lists image digests and outcomes. Each gzip
contains a JSON report and the corresponding console streams. Linux's
build account and host have been redacted in the banner. Original
serial hashes remain in the reports. [The replay](../../thread-compression/archive.py)
checks the systemd startup, Ubuntu and Python observations, the masked
offline firmware timer, [warning baselines](references.json), data sizes,
worker identities, timing intervals, shutdown and the saved outcomes.
It recognizes the exact initial rejection separately. A failed shutdown
or missing marker fails replay even for the original two comparisons.

We ran the [disk reviewer](../../thread-compression/README.md#run-the-comparison)
on the private machine images. This compact archive keeps the before and
after hashes and final filesystem check summaries. The disk images and
full QEMU launches stay outside Git. The VMs used AArch64 TCG and
x86-64 KVM on the same Linux host.
