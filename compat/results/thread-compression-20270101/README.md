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

## Full comparisons

Each row below used Linux, the ordinary Server build
and a measured Server build. Each boot used a fresh disk copy.

| Revision | Guest | CPUs | Slices for these two TIDs | Overlap inside both calls |
| --- | --- | ---: | ---: | ---: |
| `203fcd0` | AArch64 TCG | 1 | 0 | 0 ns |
| `203fcd0` | AArch64 TCG | 4 | 71 | 2,047,040 ns |
| `203fcd0` | x86-64 KVM | 1 | 0 | 0 ns |
| `203fcd0` | x86-64 KVM | 4 | 19 | 1,998,573 ns |
| `e7c85ad` | AArch64 TCG | 1 | 0 | 0 ns |
| `e7c85ad` | AArch64 TCG | 4 | 56 | 2,039,072 ns |
| `e7c85ad` | x86-64 KVM | 1 | 0 | 0 ns |
| `e7c85ad` | x86-64 KVM | 4 | 13 | 1,990,399 ns |
| `4860947` | AArch64 TCG | 1 | 0 | 0 ns |
| `4860947` | AArch64 TCG | 4 | 74 | 2,049,520 ns |
| `4860947` | x86-64 KVM | 1 | 0 | 0 ns |
| `4860947` | x86-64 KVM | 4 | 19 | 2,002,801 ns |

The second revision checks the worker's active page table before
entering user space, on return and after switching back to idle.
The third also checks CPU 0's table and the order of the two trap
handlers. All twelve boots of each revision in this table completed
and passed the disk review.

For `4860947` the one-CPU runs used RAM-backed disk copies on the
QEMU host. The four-CPU runs used its local ext4 volume. These controls
check data and thread placement. The change in disk location makes
elapsed boot times unsuitable for comparison.

The first measured x86-64 boot with one CPU stopped at a
[flush timeout](../thread-mount-rejected-20270101/README.md#a-later-flush-timeout-on-one-cpu)
before starting user space. The table uses a complete three-boot repeat.
[The replay test](../../thread-compression/test_mount.py) matches its
kernel, input disk and QEMU hashes to the failed boot. The cause of
the timeout remains open.

`pair_runs` in the index counts all paired entries across the boot.
The table counts only entries for the two compression workers.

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
