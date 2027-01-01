# Reading the Linux observations

## Physical hardware

The Jetson AGX Xavier [serial probe](xavier-20270101/README.md),
[first BusyBox boot](xavier-20270101/kernel/README.md) and
[three four-core boots](xavier-20270101/smp/README.md) have separate
transcripts, original serial bytes and image digests.

## Building the kernel

[Two clean rebuilds](bootstrap-20270101/README.md) start with a public
GitHub checkout and end with a newly built kernel running Rust and Verus.
The records include the Linux control, guest transcripts, test binaries'
hashes and an offline checker.
The [empty-cache records](bootstrap-20270101/cold/README.md) include
the locked Cargo downloads, per-test comparisons and a version edit.

## What other programs wait for

The [first latency series](latency-20261231.json) has one standard and
one diagnostic pair of boots at each setting. The standard Keruba image
is from `308d00b`. The measurements below use the standard builds. A pair
runs the [same checked work](../latency/README.md) on Linux 6.12.121
and Keruba, with 128 pipe and 128 timer samples per phase on each.
Here are the guest-clock 99th percentiles in milliseconds while the
writer issues eight `fsync` calls.

| Guest machine | Linux pipe | Keruba pipe | Linux timer late | Keruba timer late |
| --- | ---: | ---: | ---: | ---: |
| AArch64 TCG, 1 CPU | 7.28 | 10,349.83 | 7.33 | 10,347.82 |
| AArch64 TCG, 4 CPUs | 13.05 | 8,297.29 | 11.09 | 10,564.03 |
| x86-64 KVM, 1 CPU | 0.006 | 503.93 | 0.048 | 502.23 |
| x86-64 KVM, 4 CPUs | 0.048 | 532.17 | 0.023 | 530.53 |

The second series used the optional counters in `b5d491f`. Every Keruba
boot issued 18,138 reads (82,169,856 bytes), 1,351 writes (68,640,768
bytes) and 130 flushes across all phases. The four-CPU runs had up to
three outstanding worker tickets. The longest delay between release
and collection was 4.88 s on Arm and 596 ms on x86. All tickets came
back. Every disk passed offline checks, including the contents of all
24 MiB written by the two workloads.

The timings include emulation and host load. Arm times varied by seconds
between runs, so these are individual observations. The JSON preserves
per-run hashes, overlap counts and distributions for all phases. The
earlier single-sampler experiments are excluded because a slow pipe
reply could prevent the next timer from being armed during the work.

### Comparing ext4 reads in groups

A [second set of paired runs](latency-batching-20261231.json) compares
the standard builds immediately before (`1202f41`) and after (`ff628e5`)
the [staged file comparison change](../../docs/linux-storage.md).
Here are the 99th percentiles in milliseconds for Keruba during the
same eight `fsync` operations. Both sets use the same two sampler
processes, 128 observations per metric, and freshly copied filesystems.
Every pair has a Linux control. Full distributions and work overlap
counts are summarized in the JSON.

| Guest | Pipe before | Pipe after | Timer late before | Timer late after |
| --- | ---: | ---: | ---: | ---: |
| Arm TCG, 1 CPU | 5,379 | 618 | 5,377 | 616 |
| Arm TCG, 4 CPUs | 8,842 | 545 | 8,845 | 715 |
| x86 KVM, 1 CPU | 493 | 129 | 492 | 127 |
| x86 KVM, 4 CPUs | 484 | 134 | 482 | 132 |

With the counters enabled, `ff628e5` issued **1,334 reads** in every
configuration, down from 18,138 in the initial instrumented runs.
The byte totals, 1,351 writes and 130 flushes were identical. All
disks passed the offline filesystem and file-content checks. Reading
adjacent blocks in one request reduces the work CPU 0 spends submitting
requests. The driver still waits synchronously, and long delays remain.
These are individual runs under variable host load. The shared-mapping
phase already compared adjacent pages in groups.

The [diagnostic controls](diagnostics-20261231.json) separately exercise
five checks per machine at `b5d491f`. A stopped pipe read, a recovered
descriptor limit and two different single-flush failures were identified
from the [kernel counters](../diagnostics/README.md) alone. A fifth
clean case passed shutdown, filesystem and byte checks. A deliberate
timeout and two reported I/O errors per machine are expected here.

The [terminal comparison](diagnostics-terminal-20270101.json) preserves
22 complete console streams, the diagnostic counters and the events for
the relevant call in each pressure, timeout or deferred failure test.
At `47bf33e`, both four-CPU guests recorded a shutdown error but ended
with the normal poweroff marker after a final flush failed. The current
reviewer rejects both recordings. At `e06053e` all 20 checks passed on
one and four CPUs on both architectures. All eight injected flush errors
ended with the specific failure and no clean marker. The four successful
writes passed e2fsck and the 4,096-byte readback. The archive includes
the e2fsck output and the hashes of the original diagnostic records.
Run `python3 -B -m unittest compat.diagnostics.test_terminal` to check
the consoles and counters offline. New runs use the
[diagnostic fixtures](../diagnostics/README.md) to repeat the disk checks.

The [block timeout tests](../diagnostics/block_wait.md) retain
[20 ordinary Ubuntu Base consoles](diagnostics-block-wait-20270101.json).
At `368ce14` four read delays stopped the mount and four write delays
caused an I/O error after the program had passed. Each recorded the
operation and elapsed wait. The four controls powered off cleanly.
The other eight recordings show the earlier behavior at `e106a85`.

## Existing workloads after the thread changes

At `cba3a93` Alpine started OpenRC, installed a package, verified it on
the other kernel and removed it on the first one. The
[Arm](thread-regression-cba3a93/arm64-alpine.json) and
[x86-64](thread-regression-cba3a93/x86_64-alpine.json) summaries cover
24 boots across both directions and CPU counts. We checked all the disks
and replayed the recorded boots before saving these summaries.
[Eight SSH checks](thread-regression-cba3a93/alpine-ssh.json) ran a
remote command, returned exit status 37 and allocated a terminal.
Those records retain only the console runner's four status lines per
boot. The kernel hashes come from the build manifest. To verify the
summaries offline run
`python3 -B -m unittest compat.alpine.test_regression_records`.

At `e82dbfe` a fresh [Arm comparison](thread-regression-e82dbfe/arm64.json)
passed all 45 checks with the original terminal byte order. A separate
[12-boot SMP run](thread-regression-e82dbfe/arm64-smp.json) used the same
two Keruba images. All nine reviewer tests passed when supplied both
sets of evidence. The [x86-64 comparison](thread-regression-e82dbfe/x86_64.json)
passed all 34 checks, including 500 immediate interrupts per kernel.
[32 context boots](thread-regression-e82dbfe/x86_64-context.json) and
[776 storage boots](thread-regression-e82dbfe/x86_64-ext4.json) passed
independent review. The 16 deliberately interrupted transactions needed
recovery. All other volumes were clean.

The kernel source at `5858c7a2545a01a5eb9932ec45e2711ca4bb6462`
passed all 45 standard checks in the [Arm comparison](thread-regression-5858c7a/arm64.json).
The [independent 12-boot SMP run](thread-regression-5858c7a/arm64-smp.json)
used the same two Keruba images, and all nine Arm reviewer tests passed
with both sets of evidence. The Arm runs used harness revision
`ec9a39f1c79c7fe5bf69bcb0951a23a95404b189`.

The [x86-64 comparison](thread-regression-5858c7a/x86_64.json) passed all
32 standard checks under KVM at harness revision
`3fe1563ceea910481a6c7b0a9cb5c99ec6cc65c6`, with the unused PS/2
controller disabled on both paired guests. Both architectures matched
all 21 BusyBox batch cases, the SSH observations and the exact 258-byte
`echo-ack-crlf-v1` terminal transcript. The transcript records `^Cseen`,
the interrupt status 130 and a shell exit with status 7.

The [32 independent x86-64 context boots](thread-regression-5858c7a/x86_64-context.json)
used the same comparison and harness revision. The
[776 x86-64 storage boots](thread-regression-5858c7a/x86_64-ext4.json)
used the disk kernel from the comparison and harness revision
`ec9a39f1c79c7fe5bf69bcb0951a23a95404b189`. All 39 suites matched
the earlier effects at each CPU count. Of 776 boots, 760 ended cleanly
and 16 required recovery after deliberate interruptions.

The [x86-64 immediate Ctrl-C run](x86_64-immediate-ec9a39f.json)
at `ec9a39f` failed. On four CPUs Linux printed `\r\n^C` in place of
`^C\r\n` at zero-based iteration 307. All 499 other Linux iterations
and all 500 Keruba iterations matched. Both regular paired series
passed at every CPU count in that run. The [offline replay](../test_x86_immediate.py)
reconstructs the 1,000 console responses from the ordered byte runs.
The original boot and shutdown streams stay in the local evidence.

At `4860947babcf47c978ee11b8b6990b7c6932802d` we checked that the
Server scheduling work left the ordinary profiles working. The
[Arm comparison](thread-regression-4860947/arm64.json) passed 45 checks.
A [second Arm run](thread-regression-4860947/arm64-smp.json) repeated
12 multicore boots. The [x86-64 comparison](thread-regression-4860947/x86_64.json)
passed 32 checks under KVM. Both architectures matched the 21 BusyBox
cases, the complete 258-byte interactive transcript and the SSH checks.
The extra 500-interrupt stress test was outside these runs.

The [32 x86-64 context boots](thread-regression-4860947/x86_64-context.json)
used the same serial and network kernels as the comparison. The
[776 x86-64 storage boots](thread-regression-4860947/x86_64-ext4.json)
used its disk kernel. All 39 suites matched at each of one through
four CPUs. The reviewer ran twice and found the expected 16 volumes
requiring recovery and 760 clean volumes. These are separate from
the [Server mount timeouts](thread-mount-rejected-20270101/README.md).

The [first rejected four-CPU AArch64 musl control](thread-musl-rejected-20270101/README.md)
records the `48db0b5` thread gate. Both one-CPU captures passed strict
review. Four-CPU Linux reported six passing pthread cases and a clean
shutdown, then failed strict review because an `hrtimer` notice appeared
between the two steps of case 06. The gate stopped before the four-CPU
Keruba boot, leaving that pair skipped. Replay the rejection with
`python3 -B -m unittest compat.threads.test_musl_negative`.

Three [Arm Linux controls](arm-controls-b5a1833.json) at `b5a1833`
also failed the BusyBox console check. All six boots ran 21 batch
cases and the shell exited with status 7 as expected. The second
one-CPU and two-CPU boots printed the newline before `^C`. The second
three-CPU boot omitted `^C`. Each comparison stopped at byte 87 and
skipped the corresponding Keruba pair. The one-CPU failure belongs to
an integration run interrupted later when the host lost its working
directory. Run `python3 -B compat/test_arm_controls.py` to replay the
recorded observations against the exact comparator.

The same file retains an Alpine Linux control from the first package
comparison at that revision. A timer notice landed between the CPU count
and its newline. The checker still rejects this mixed line. The excerpt
keeps selected boot and shutdown lines, the complete observation block
and the shell status. SHA-256 hashes identify the full logs.

The [failed Linux controls](arm-controls-20270101.json) at `d6b2b82`
preserve both BusyBox transcripts, the input and log hashes, and the
original and replayed diagnostics. All 21 batch cases matched in both
Linux boots. The changed Ctrl-C echo order and a timer notice in a
separate shell check each failed an exact terminal comparison. No
paired result was available for that BusyBox run.

At `f0e96a6`, the [Arm comparison](thread-regression-f0e96a6/arm64.json)
passed all 45 network and SMP checks. The [x86-64 comparison](thread-regression-f0e96a6/x86_64.json)
passed all 34 checks under KVM, including 500 immediate interrupts per
kernel. The 21 BusyBox observations, interactive bytes and SSH command
outcomes on each architecture match the corresponding 31 December
results. These are independent processes. A single address space still
runs on one CPU at a time.

The [32 x86-64 context boots](thread-regression-f0e96a6/x86_64-context.json)
used both serial and network builds, one to four CPUs, two kernels and
two repetitions. The [ext4 comparison](thread-regression-f0e96a6/x86_64-ext4.json)
used the same disk image kernel as the general comparison. All 39 suites
agreed with the earlier effects at each CPU count. Of 776 boots, 760
ended cleanly and 16 interrupted transactions required recovery as expected.

Run `python3 -B -m unittest compat.test_linux_matrix` to compare the
archived results and check the x86-64 report links. Replaying raw guest
captures requires the local run directories. The earlier interrupted
[Arm comparison](../../docs/progress.md#rerunning-the-review-checks) stays
separate from the passing run.

## Thread resource use

At `aeedbe7` the [Arm](thread-reclamation-aeedbe7/aarch64.json) and
[x86-64](thread-reclamation-aeedbe7/x86_64.json) records cover 36
boots of Linux, standard Keruba and diagnostic Keruba. Each passed
execution and independent replay. The last live sample after 128
joins and 32 child exits matched the zero-batch control in all ten
pools. There were 303 private frames on Arm and 304 on x86-64.
Both included one startup `ENOMEM` even in the control. The two
reports retain this observation.

After the heap fix at `cba3a93`, all 36 boots passed again using the
same three payloads per architecture. All 12 diagnostic boots recorded
zero resource-limit errors. The final private frame counts stayed the
same. Both [Arm](thread-reclamation-cba3a93/aarch64.json) and
[x86-64](thread-reclamation-cba3a93/x86_64.json) passed raw capture
review.

At `b5a1833` all 36 [Arm](thread-reclamation-b5a1833/aarch64.json) and
[x86-64](thread-reclamation-b5a1833/x86_64.json) boots passed full replay.
Both architectures matched the previous initial and final counts in all
ten pools and recorded no new limit errors. Two builds of each updated
initramfs were byte-identical. PID 1 now prints the result after the
workload and drains the terminal before shutdown.
[Two earlier Arm Linux captures](thread-reclamation-b5a1833/rejected-linux.json)
retain the serial output from the first marker through poweroff. One had
a timer notice between markers. One ended mid-report. The checker
still rejects both.

At `48db0b5` the [Arm](thread-reclamation-48db0b5/aarch64.json) and
[x86-64](thread-reclamation-48db0b5/x86_64.json) records cover 36 boots
with the same fixture digests and separate standard and diagnostic Keruba
images. Offline review reproduced both summaries from the saved launches
and logs and verified the Keruba images and layouts by hash. The last
live sample matched the zero-batch control in all ten pools, with 303
private frames on Arm and 304 on x86-64. All 12 diagnostic boots recorded
zero limit errors.

[Six later revisions](../diagnostics/README.md#reclaiming-resources-after-thread-batches)
passed another 216 boots and independent replay, through the shared
worker path at `e7c85ad`. The 72 diagnostic boots kept the same final counts,
including the two private frames already present in each empty control.
The test reads the final counts before the kernel drains user resources.

The first attempt at a zero-batch control on each architecture
failed a rule intended for the threaded workload. PID 1 finished
on CPU 0 without sending work to the other CPUs. The
[runner](../diagnostics/README.md#reclaiming-resources-after-thread-batches)
now permits this for the empty control alone. The positive batches
require worker activity. Run the compact checks with
`python3 -B -m unittest discover -s compat/diagnostics`.

### Ubuntu Server thread resources

[The comparison](../threads/README.md#measure-resources-on-ubuntu-server)
used the standard and diagnostic Server kernels at `51754dc`. Each row
covers four private boots. Linux and standard Keruba ran the Python
workload. Diagnostic Keruba ran a single-thread control and the same
workload with 32 workers in eight batches. All 16 runs passed offline
review, including the filesystem check. The offline images masked
`fwupd-refresh.timer` in every boot.

| Run | Final private frames in both boots | Sampled peak in control | Sampled peak with threads | Worker dispatches returned in threaded diagnostic |
| --- | ---: | ---: | ---: | ---: |
| [AArch64, 1 CPU](thread-server-resources-51754dc/aarch64-1.json) | 923 | 23,655 | 23,147 | 0 |
| [AArch64, 4 CPUs](thread-server-resources-51754dc/aarch64-4.json) | 923 | 24,305 | 24,305 | 38,241 |
| [x86-64, 1 CPU](thread-server-resources-51754dc/x86_64-1.json) | 1,857 | 38,603 | 38,117 | 0 |
| [x86-64, 4 CPUs](thread-server-resources-51754dc/x86_64-4.json) | 1,857 | 38,550 | 38,401 | 36,736 |

All ten final counts matched the respective control. Each had one
process, one task, one address space and one descriptor table with
four descriptors and two open files. No wait, pipe or shared page
remained. Only PID 1's reboot call was active. None of the eight
diagnostic runs reported a resource limit, failed writeback or device
timeout. The counts cover the full boot. Scheduling can affect peak
samples. The observations establish the final occupancy in these runs.

The four summaries and eight compressed, bounded diagnostic traces are
in [the archive](thread-server-resources-51754dc). Run
`python3 -B -m unittest compat.threads.test_server_measure` to verify
the trace hashes, replay the resource checks and recompute the deltas.
A full replay also needs the original disks and consoles on the test host.

## Shared files and directory writeback

The [ext4 handoff record](ext4-shared-2ed9379/README.md) covers 32
boots on AArch64 and x86-64, six earlier stops in directory writeback
and one rejected Linux console. The second probe adds a directory
larger than 128 KiB, with 513 links to the shared file.

## Threads and shared pages without a disk

The [CPU-counted initramfs comparison](shared-anon-20270101/manifest.json)
at `d6b2b82` keeps all 16 serial streams. Each Linux and Keruba pair
ran twice on Arm and x86-64 with one and four CPUs. A musl executable
moved a sleeping child to a second futex, alternated parent and child
using a process-shared mutex and condition variable, and joined 16
new threads. Run `python3 -B compat/shared-anon/record.py review` to
[replay the archive](../shared-anon/README.md#replay-the-archive).

## First shared-root user overlap

The [first 24 captures](thread-pair-20270101/report.json) compare
Linux, standard Keruba and the first paired build at one through four
CPUs on AArch64 TCG and x86-64 KVM. [The table and replay](../thread-pair/README.md#first-observations)
use the two TIDs printed by each program and check both user intervals.
Another [24 boots](thread-phase-20270101/report.json) add the
[image filter's work windows](../thread-phase/README.md#what-we-measured)
to those checks. The [Server candidate](thread-phase-server-20270101/report.json)
repeated the filter with Linux and two Keruba builds from `4860947`.
All [24 additional boots](../thread-phase/README.md#with-pairing-enabled-by-default-on-server)
passed. These experiments are separate from the standard comparison below.

[Python compression on Ubuntu Server](thread-compression-20270101/README.md)
shows the first failure to overlap under weighted scheduling and the
two successful pilots. Full comparisons at `203fcd0`, `e7c85ad` and `4860947` measured about
2 ms of overlap on four CPUs and none on one CPU on both architectures.
The replay retains the two failures. The x86-64 one-CPU measurement is
a repeat after the mount timeout described below.

[Per-thread floating-point state](../thread-fenv/README.md) matched
on [all eight boots](thread-fenv-20270101/fenv.json). Three rounding
modes survived barrier waits, CPU changes and signal delivery.

The [Rust standard library comparison](../thread-rust/README.md)
runs a scoped worker pool with bounded channels and a reusable barrier.
All [eight Ubuntu Base boots](thread-rust-20270101/rust.json) checked
each output and all nine thread-local destructors. Rust is built
separately from the GCC cases in the combined gate.

### Wake and update in one futex call

The [four wake-op cases](../thread-wake-op/README.md) exercise both
private queues and shared aliases. The [old Server build](thread-wake-op-20270101/initial.json)
failed all four, including the update before an unsupported comparison.
At `46aa634`, [all eight boots](thread-wake-op-20270101/wake-op.json)
matched Linux on both architectures with one and four CPUs. This separate archive
predates version 23 of the combined gate, which includes all four cases.

### Typed futex calls

The [six typed futex tests](../thread-futex2/README.md) cover single-word
waits, wakes and requeue. We kept the [incorrect signal expectation](thread-futex2-20270101/expectation.json)
from the early Linux controls. The corrected tests
[all hit missing system calls](thread-futex2-20270101/initial.json)
at `276814f`. The [first implementation](thread-futex2-20270101/restart.json)
passed five. At `c46d51a` [all six matched](thread-futex2-20270101/futex2.json)
on Linux and Keruba at both CPU counts on both architectures.

## Repeated SQLite workers

The [64-batch comparison](thread-steady-20270101/README.md) used the
same Ubuntu roots, QEMU binaries and Server kernels as the shorter
pool tests at `b216ca6`. Every writer created and joined 256 workers.
Each reader recovered the other kernel's 256 committed rows and 66
journal messages after clean shutdown. All 32 disk-backed boots and
the four RAM-backed pilot boots passed. In [16 additional boots](thread-steady-20270101/interval.md)
we also measured the virtual disk during the service. All eight new
writers and their eight readers passed. The saved consoles and
timings have a [standalone review](thread-steady-20270101/README.md#how-to-check-the-results).

We kept a [separate timeout record](thread-steady-20270101/monitor/README.md)
for an earlier Arm attempt that stopped before the readers ran.

## Combined thread comparisons

Three [interrupted Arm runs](thread-mount-rejected-20270101/README.md#interruptions-on-the-external-drive)
recorded I/O errors in Linux and Keruba. The laptop
[logged the loss of the volume](thread-mount-rejected-20270101/host-removal.json)
during all three boots. We excluded these runs. The mount timeouts below all
used the test server's local array.

[Three four-CPU Server boots](thread-mount-rejected-20270101/README.md)
stopped at ext4 mount before any workload started. Their serial logs
and offline disk checks are kept separately from completed comparisons.
A [later one-CPU failure](thread-mount-rejected-20270101/README.md#a-later-flush-timeout-on-one-cpu)
records a flush timeout. The stopped disk matched the earlier x86-64
disk byte for byte. We verified journal recovery on a separate copy.
[Repeating those three boots](thread-mount-rejected-20270101/README.md#separate-repeats-on-ram-backed-disks)
using RAM-backed copies of the same inputs succeeded.
[All four later repeats](thread-mount-rejected-20270101/README.md#four-repeats-on-the-same-array)
passed on the same RAID10 volume with one guest at a time. Each fresh
copy passed a read-only filesystem check. All four failed disks kept
their original hashes. A separate [timing run for each case](thread-mount-rejected-20270101/README.md#timing-the-virtual-disk)
recorded 91,910 completed read, write and flush requests. None reached
the guest's 30-second deadline. The earlier cause remains open.
[Five pairs of tests](thread-mount-rejected-20270101/README.md#preparing-the-private-disk-before-launch)
compared syncing the new disk with waiting before launch.
[Eight further boots](thread-mount-rejected-20270101/README.md#measuring-the-first-flush)
isolated the time spent in the first flush on each workload.
We then [delayed individual replies](thread-mount-rejected-20270101/delay/README.md)
to distinguish write and flush timeouts on a private test disk.

At `b216ca6`, the [Arm](thread-gate-b216ca6/aarch64.json) and
[x86-64](thread-gate-b216ca6/x86_64.json) reports each cover 128 native
and 32 Server boots on one and four CPUs. Version 24 still runs 164
glibc cases and six musl cases. Both reports matched independent review
byte for byte after the kernel changed how it
[restores interrupted calls](../../verification/futex-wake/README.md#restoring-registers-on-interruption).
The [eight additional boots](thread-interrupt-20270101/interrupt-plain.json)
check three timed waits without `SA_RESTART` separately. The
[328 LTP boots](ltp-20260930/README.md#interrupted-calls-regression)
used the same Server kernel binaries.

At `bee1222`, version 24 added [six single-word futex cases](../thread-futex2/README.md).
The [Arm](thread-gate-bee1222/aarch64.json) and
[x86-64](thread-gate-bee1222/x86_64.json) runs each passed 128 native
boots and 32 Server boots. The native tests cover 164 cases in 31 glibc
suites and six musl cases on Alpine. Both reports matched a second
review of the saved boots byte for byte. The
[LTP comparison](ltp-20260930/README.md#typed-futex-regression) used
the same Keruba kernel binaries in its 328 separate boots.

At `276814f`, version 23 added [floating-point state](../thread-fenv/README.md)
and [futex wake operations](../thread-wake-op/README.md). The
[Arm](thread-gate-276814f/aarch64.json) and
[x86-64](thread-gate-276814f/x86_64.json) runs each passed 124 native
and 32 Server boots across one and four CPUs. The native tests ran 158
glibc cases in 30 suites and six musl cases on Alpine. A second review
reproduced both reports byte for byte. The standard Server kernels
allow paired execution. The reports test behavior and contain no
per-thread timing measurements.

At `4860947` we tested the Server build with paired thread entry
enabled by default. The version 22 comparison passed 116 native
and 32 Server boots on [Arm](thread-gate-4860947/aarch64.json)
and again on [x86-64](thread-gate-4860947/x86_64.json). Across the
28 glibc suites there were 153 cases, plus six Alpine musl cases.
Both summaries matched a second review of all 296 boots byte for
byte. Only the [separate timing builds](../thread-phase/README.md)
recorded the overlap of the two user threads.

At `48ce6e6` the scheduler considered both CPU assignments for the
selected siblings. The version 19 comparison added per-thread nice
values. Both [Arm](thread-gate-48ce6e6/aarch64.json) and
[x86-64](thread-gate-48ce6e6/x86_64.json) passed 104 native and 32
offline Server boots each. Replaying every saved boot reproduced
both reports byte for byte.

With weighted selection at `203fcd0`, both the
[Arm](thread-gate-203fcd0/aarch64.json) and
[x86-64](thread-gate-203fcd0/x86_64.json) runs passed version 18.
Each ran 100 native boots and 32 offline Server boots. Replay produced
identical reports on both architectures. The [separate compression
test](thread-compression-20270101/README.md#full-comparisons)
observed both workers running together during their calls.

The first Server candidate with paired user execution enabled by
default at `f57ec50` passed the version 18 comparison on
[AArch64 TCG](thread-gate-f57ec50/aarch64.json) and
[x86-64 KVM](thread-gate-f57ec50/x86_64.json). Each run covered 100
native and 32 offline Server boots. A separate review of the same
captures produced identical reports. This candidate could pair
siblings only when all tasks had ordinary scheduling weight. The
[compression experiment](thread-compression-20270101/README.md)
shows why correct results alone cannot establish simultaneous execution.

Version 18 at `e849168` [passed on AArch64 under TCG](thread-gate-e849168/aarch64.json)
with 100 native and 32 offline Server boots. The 145 glibc and six musl
cases include [a full descriptor table during clone](../thread-capacity/README.md).
The reviewer reproduced the report byte for byte. This kernel schedules
one thread at a time in each address space.

Version 17 at `4b8342e` passed on [x86-64 under KVM](thread-gate-4b8342e/x86_64.json).
It includes [five fork callback cases](../thread-atfork/README.md)
while another thread is live. The 96 native boots cover 141 glibc cases
and six musl cases. Another 32 boots exercised Ubuntu Server. The
reviewer reproduced the full report byte for byte, including the
build record.

At `9facf89` the [x86-64 KVM run](thread-gate-9facf89/x86_64.json) and
[a full AArch64 TCG repeat](thread-gate-9facf89/aarch64.json) each passed
80 native and 32 offline Server boots. Version 14 covered 116 glibc and
six musl cases, including [six checks of futex timeout arguments](../thread-arguments/README.md).
Offline review checked the kernel build records and reproduced both
reports byte for byte. The first [Arm mount failure](thread-mount-rejected-20270101/README.md)
is still recorded separately.

Version 13 at `5bdd9ab` passed [on AArch64 under TCG](thread-gate-5bdd9ab/aarch64.json)
and [on x86-64 under KVM](thread-gate-5bdd9ab/x86_64.json). Each
comparison covered 110 glibc and six musl cases in 76 native and
32 offline Server boots. Replay checked the recorded build and reproduced
both reports byte for byte. The x86-64 result uses a fresh run after
the [earlier mount timeout](thread-mount-rejected-20270101/README.md).

At `51754dc` [AArch64 under TCG](thread-gate-51754dc/aarch64.json)
and [x86-64 under KVM](thread-gate-51754dc/x86_64.json) each passed
68 native and 32 offline Server boots. Version 12
added [six futex wake cases](../thread-wake/README.md), bringing the
total to 98 glibc and six musl cases. Independent review reproduced
both reports byte for byte. The [earlier Linux requeue observation](thread-wake-placement-20270101/reference/README.md)
remains separate.

At `e025172` both [AArch64 TCG](thread-gate-e025172/aarch64.json) and
[x86-64 KVM](thread-gate-e025172/x86_64.json) passed 64 native and 32
offline Server boots apiece. Version 11 added the six [robust list
cases](../thread-robust/README.md), for 92 glibc and six musl cases.
Replaying all 192 boots from the saved artifacts, including the
filesystem checks, reproduced both reports byte for byte.

At `5858c7a` the [x86-64 run](thread-gate-5858c7a/x86_64.json)
passed 60 native and 32 offline Server boots under KVM. Version 10 added
six [waitable shared VM cases](../thread-vm/README.md), for 86 glibc and
six musl cases in each comparison. Replaying the 92 boots, including the
disk checks and cross-kernel reboots, reproduced the report byte for byte.

At `e740d5b` the [Arm run](thread-gate-e740d5b/aarch64.json) under TCG
and the [x86-64 run](thread-gate-e740d5b/x86_64.json) under KVM
each passed all 56 native and 32 offline Server boots. Version 9
includes the five [thread ID cleanup cases](../thread-tid/README.md),
bringing the totals to 80 glibc and six musl cases. Independent replay
of the captured runs reproduced both reports byte for byte.

At `48db0b5` the [x86-64 run](thread-gate-48db0b5/x86_64.json)
passed 52 native and 32 offline Server boots under KVM. Version 8 adds
six glibc cases for private file tables, bringing the total to 75 glibc
and six musl cases. The independent replay produced an identical report.
On Arm the [Linux timer notice](thread-musl-rejected-20270101/README.md)
interrupted the four-CPU musl case. That run did not complete.

The [x86-64 resource release run](thread-gate-b5a1833/x86_64.json)
at `b5a1833` passed 48 native and 32 offline Server boots on KVM.
Version 7 adds four tests of the last pipe writer, bringing the glibc
case count to 69 alongside six musl cases. Independent replay produced
an identical report, including the state of the firmware timer.

The [x86-64 scheduling run](thread-gate-4ff867b/x86_64.json) at
`4ff867b` repeats version 6 after the kernel began checking the selected
thread and its address space at worker dispatch. All 44 native and
32 offline Ubuntu boots passed on KVM. Reviewing the captures and
disks independently produced a byte-identical report.

The [x86-64 limits run](thread-gate-d6b2b82/x86_64.json) at `d6b2b82`
passed 44 native boots and 32 Ubuntu Server boots with one and four
CPUs. Version 6 adds six glibc process-limit cases, for 65 glibc and six
musl cases. Linux and Keruba ran the same workloads. All 32 offline
Server boots confirmed the scheduled firmware refresh timer was
masked. Replaying all 76 captures produced an identical report.

The [x86-64 affinity run](thread-gate-5e3a5b3/x86_64.json) at
`5e3a5b3` passed all 40 native boots and 32 Ubuntu Server boots.
Version 5 checks 59 glibc cases and six musl cases on both kernels
with one and four CPUs. A separate review of all 72 captures produced
a byte-identical report. This includes the worker handoff that
[stalled on two earlier boots](thread-stall-20270101/manifest.json).

A [four-CPU Arm service run](thread-maintenance-20270101.json) at
`ca2ee8d` failed when systemd started a scheduled firmware refresh.
The five application starts passed, but the machine did not finish in
the required running state. The record includes the console excerpts
and launch arguments for both kernels. See the [offline timer setting](../ubuntu/service.md#offline-thread-comparisons)
used by version 6. The earlier run stays excluded.

The [x86-64 membership run](thread-gate-43a679c/x86_64.json) at
`43a679c` adds five glibc CPU clock cases. Its 36 native boots and 32
Ubuntu Server boots passed. A separate review of all 68 captures
produced the same report byte for byte. This version 4 gate predates
the CPU affinity tests. Those tests found a problem when a busy
worker and a busy sibling were pinned to different CPUs.

The [x86-64 report](thread-gate-ca2ee8d/x86_64.json) uses the Server
kernel built from `ca2ee8d6c2ceff4589fc4174bc2294229fca0e8f` and Linux
6.12.121 on KVM. One and four CPUs each ran 48 glibc cases and six
musl cases, Python threads, the SQLite pool and service, WAL recovery
and systemd temporary file cleanup. The 32 native and 32 Server boots
passed fresh execution and separate review. The original version 2
report and the version 3 review at `ebb48dd` agree on all shared fields.
The latter also records the worker counters.

Run `python3 -B compat/threads/summary.py compat/results/thread-gate-ca2ee8d/x86_64.json`
for the [offline consistency checks](../threads/README.md#checking-a-saved-report).
The CPU clock suite was added after this run.

## Threads on Ubuntu

In the [first permission checks](thread-fault-20270101/initial.json)
at `3f5626e`, the Arm signal handler received the right address but
the wrong reason for both faults. x86-64 already matched Linux.
After the [Arm change](../thread-fault/README.md) at `af60b41`,
[all eight boots](thread-fault-20270101/fault.json) reported that the
mapping existed and the requested access was forbidden.

All three [CPU interval timer checks](../thread-itimer/README.md)
[first failed](thread-itimer-20270101/initial.json) at `10aebf8`.
At `3f5626e`, both Linux and Keruba [passed all three cases](thread-itimer-20270101/itimer.json)
on Arm and x86-64 at one and four CPUs. A worker used the CPU time its
sibling had budgeted. Fork preserved the timers in the parent and
left them off in the child.

The [normal scheduling policy checks](../thread-policy/README.md)
[first failed](thread-policy-20270101/initial.json) at `e7c85ad` on
both architectures with one and four CPUs. At `10aebf8`, Keruba and
Linux [passed both cases on every boot](thread-policy-20270101/policy.json).
glibc could query a live sibling, set its normal policy and explicitly
choose `SCHED_OTHER` when starting a thread.

The [niceness comparison](../thread-nice/README.md) passed on all
[eight boots](thread-nice-20270101/nice.json) at `e849168` and on Linux.
The leader changed one worker's priority. A process group query then
found the highest priority on the other worker. A new thread inherited
the changed value from its creator. Both workers finished their fixed
calculations. This case makes no claim about throughput.

With all 12 descriptor slots in use, a [pidfd request](../thread-capacity/README.md)
failed before publishing a child. The parent retained its pipe aliases
and record lock. Freeing one slot let the next request succeed. All
16 observations per kernel matched Linux on AArch64 and x86-64 with
one and four CPUs, both [before](thread-capacity-20270101/before/capacity.json)
and [after](thread-capacity-20270101/capacity.json) the change at `e849168`.
The two comparisons use the same four Linux boots.

At `e106a85` all five [glibc fork cases](../thread-atfork/README.md)
matched Linux 6.12.121 on their first run. The [eight boot records](thread-atfork-20270101/atfork.json)
cover AArch64 and x86-64 with one and four CPUs. The leader stayed live
while a worker forked and ran a new program. The other cases check
handler order, a mutex handoff, an inherited file and pending signals.

At `2ed9379` the [first eight-case comparison](thread-clone3-20270101/initial.json)
recorded `ENOSYS` on all 24 direct calls to create a waitable `clone3`
child. Both glibc spawn cases passed in all four boots. At `e106a85`
[all 32 observations](thread-clone3-20270101/clone3.json) matched Linux
6.12.121 across AArch64 and x86-64 with one and four CPUs. The
[probe](../thread-clone3/README.md) checks which thread can reap a child,
which process sees a file close and where the kernel writes the IDs.

At `d05b126` all six [waitable file-table cases](thread-fdshare-20270101/initial.json)
and five of the six [lock cases](thread-locks-20270101/initial.json)
stopped at `clone` with `EINVAL`. The remaining pthread case found no
conflict after the worker took a private table. At `761deca` the
[descriptor results](thread-fdshare-20270101/fdshare.json) and
[lock results](thread-locks-20270101/locks.json) matched Linux 6.12.121
in all 48 observations per kernel. Each suite has four Linux boots,
four earlier Keruba boots and four current Keruba boots across one and
four CPUs on AArch64 TCG and x86-64 KVM. Both four-CPU x86 descriptor
runs returned PID 1 from one worker at shutdown. The recorded TID and
all three parked workers are required when replaying those captures.

[Native pthreads](threads-20261231/native.json) and
[Python threads](threads-20261231/python.json) cover sixteen boots at
Keruba `cdfbd2d`. Each workload ran on Linux and Keruba at one and four
CPUs on AArch64 and x86-64. [Reproduction instructions](../threads/README.md)
include offline replay of the native boot transcripts and commands for
a fresh paired run. The Python results contain observations and hashes
from the full Ubuntu Server guests. The native tests used Ubuntu Base.

The [threaded SQLite results](ubuntu-thread-pool-20261231.json) cover
16 Ubuntu Server boots at `09fd064`. The [thread pool](../threads/README.md#threaded-sqlite-service)
checked competing transactions, snapshots, stable descriptor counts,
worker exit and cross-kernel disk handoffs on both architectures.

The [thread-exit archive](thread-exit-20261231/exit.json) adds nine
[glibc cancellation and robust mutex cases](../thread-exit/README.md) on
eight fresh boots at `308d00b`. Run
`python3 -B compat/threads/record.py review --suite exit` to replay it.
All four Linux/Keruba pairs matched. The retained Linux serial streams
have the build identity redacted. Each Keruba serial stream is unchanged.

The [synchronization archive](thread-sync-20261231/sync.json) adds seven
[glibc synchronization cases](../thread-sync/README.md) at `71023b0`.
All eight boots matched the expected steps through the final exchange
between a parent and its child. Replay it with
`python3 -B compat/threads/record.py review --suite sync`.

The [process archive](thread-process-20261231/process.json) adds
[five glibc tests](../thread-process/README.md) at `71023b0`, including
worker exec with pending signals and waiting for a sibling's child.
All eight boots passed. The four native archives cover 34 cases at one
and four CPUs on both architectures, with separate revisions and input
hashes. Replay the fourth with
`python3 -B compat/threads/record.py review --suite process`.

The [requeue archive](thread-requeue-20261231/requeue.json) includes
[four direct futex tests and one shared memfd test](../thread-requeue/README.md)
using glibc at `2d9c8b9`. The five suites now cover 39 cases in 40 boots.
Replay the additional eight with
`python3 -B compat/threads/record.py review --suite requeue`.

The [procfs archive](thread-proc-20261231/procfs.json) adds
[five cases](../thread-proc/README.md) at `db45c7e`. The six glibc
suites cover 44 cases in 48 boots across the recorded revisions.
Replay the procfs runs with
`python3 -B compat/threads/record.py review --suite procfs`.

The [I/O priority archive](thread-ioprio-20261231/ioprio.json) adds
[four cases](../thread-ioprio/README.md) at `596c58c`. The seven glibc
suites cover 48 cases in 56 boots across the recorded revisions.
Replay the priority runs with
`python3 -B compat/threads/record.py review --suite ioprio`.

The [affinity archive](thread-affinity-20270101/affinity.json) adds
[six glibc cases](../thread-affinity/README.md) at `5e3a5b3`. The two
[pre-fix runs](thread-stall-20270101/manifest.json) retain the original
four-CPU x86-64 alarm. Run
`python3 -B -m unittest compat.threads.test_affinity` to check both the
failures and the eight passing boots.

The [failed exec archive](thread-failed-20270101/failed.json) records
five cases at `51754dc`. All eight boots preserved sibling waits, pipe
lifetime, TLS and signal state through the expected errors. A successful
retry checked descriptor inheritance in the replacement program.

The [first signal checks](thread-interrupt-20270101/initial.json) on that
kernel returned `EAGAIN` in place of `EINTR` for both absolute futex
timeouts. [Eight boots](thread-interrupt-20270101/interrupt.json) at
`6760b70` matched Linux for all seven cases on the same guest disks.
Run `python3 -B -m unittest compat.threads.test_wake` to recheck the
failed and passing captures.

The [four earlier wait boots](thread-arguments-20270101/initial.json)
at `5bdd9ab` failed two cases each. Keruba checked the word before
the timeout. [Eight paired boots](thread-arguments-20270101/arguments.json)
at `9facf89` matched Linux in all [six cases](../thread-arguments/README.md).
Run `python3 -B -m unittest compat.threads.test_wake` for both records.

The [private wake archive](thread-wake-20270101/wake.json) records
[six cases](../thread-wake/README.md) at `91cf068`. Keruba matched Linux
on both architectures with one and four CPUs. The [four earlier boots](thread-wake-20270101/initial.json)
at `e025172` returned `EFAULT` for three private wake cases each.
Run `python3 -B -m unittest compat.threads.test_wake` to recheck all 12 captures.

One later x86-64 Linux reference run failed the matching wake in
case 05. [Three diagnostic trials](thread-wake-placement-20270101/reference/README.md)
counted 217 misses in 3,000 unrestricted repetitions and none in
3,000 repetitions with both participants on CPU 0. The
[updated placement check](thread-wake-placement-20270101/wake-placed.json)
passed eight paired boots on both architectures. Recheck all 13 new
captures with `python3 -B -m unittest compat.threads.test_wake_placement`.

The [robust list archive](thread-robust-20270101/robust.json) records
[six cases](../thread-robust/README.md) at `e025172`. Both architectures
matched Linux in all eight boots at one and four CPUs. The parent checked
the lock words after child exit, and during `exec` while the replacement
program was still alive. Run
`python3 -B compat/threads/record.py review --suite robust` to replay them.

The [shared VM archive](thread-vm-20270101/vm.json) preserves the
eight paired boots at `5858c7a` for [six waitable process cases](../thread-vm/README.md).
Recheck them with `python3 -B compat/threads/record.py review --suite vm`.
The [first attempt](thread-vm-first-20270101/README.md) keeps the 24
`EINVAL` results at `4da7c1d` and the Linux timeout on four x86-64 CPUs.

The [thread ID archive](thread-tid-20270101/tid.json) preserves
all eight Linux and Keruba captures for [five exit cases](../thread-tid/README.md).
The [four earlier Keruba guests](thread-tid-20270101/initial.json) at
`48db0b5` cleared a fork child's shared marker in error. A waiter on a
read-only shared page timed out. At `e740d5b` both architectures matched
Linux in all five cases at one and four CPUs, including both regressions.

The [private descriptor table archive](thread-files-20270101/files.json)
records [six glibc cases](../thread-files/README.md) at `0fc3407`.
All eight boots agreed on descriptor flags, file offsets, fork and
thread inheritance, and the last pipe writer. Recheck them with
`python3 -B compat/threads/record.py review --suite files`.

The [descriptor release archive](thread-release-20270101/release.json)
adds [four glibc cases](../thread-release/README.md) at `da5086c`.
Linux and Keruba agreed on EOF, child status and the soft file limit
after a worker requested a separate descriptor table. Run
`python3 -B compat/threads/record.py review --suite release` to check
all eight one- and four-CPU boots.

The [limit archive](thread-limits-20270101/limits.json) adds
[six glibc cases](../thread-limits/README.md) at `7ca4d76`. The
[three earlier boots](thread-limits-20270101/initial.json) retain the
data, stack and file limit failures. Check all eleven captures with
`python3 -B -m unittest compat.threads.test_limits`.

The [CPU clock archive](thread-cpu-20261231/cpu.json) adds
[five cases](../thread-cpu/README.md) at `f0e96a6`. The
[earlier kernel](thread-cpu-20261231/initial.json) passed the CPU-bound
preemption test and failed the other four cases on the same images.
Replay both with
`python3 -B -m unittest compat.threads.test_record.CpuClockRecordTests`.
The eight glibc suites now cover 53 cases in 64 paired boots across
those revisions, plus the four earlier clock boots.

The [SQLite recovery record](ubuntu-wal-exit-20261231.json) covers
16 boots at `db45c7e`. In both handoff directions the
[Ubuntu Server workload](../threads/README.md#recover-a-sqlite-log-after-the-writer-exits)
found all four committed rows, discarded 32 pending rows and preserved
a fifth row after checkpointing. The first interrupted console review
is recorded separately.

The [shutdown record](thread-stop-20261231/manifest.json) keeps an
unidentified return that failed review, its repeat, a diagnostic trace
and three fresh Arm process boots. The
[reviewer](../threads/README.md#checking-shutdown) still rejects the
unidentified return.

## Threads on Alpine

The [musl archive](alpine-threads-20261231/manifest.json) keeps all
[16 Alpine probe boots](../alpine/threads/README.md#replay-the-recorded-boots).
Before futex requeue, condition broadcast timed out in the four Keruba
TCG boots. All six cases passed on both ABIs with requeue, including
the additional x86-64 KVM boots. The Linux controls passed throughout.
Replay the recorded successes and failures with
`python3 -B compat/alpine/threads/record.py review`.

## Repeated Ubuntu service

The [service record](ubuntu-service-20261231.json) covers 16 boots at
`cdfbd2d`, including both cross-boot directions on each architecture and
CPU count. It keeps the first failed `ctypes` import separate from the
paired results. The [workload and reproduction steps](../ubuntu/service.md)
describe the signal handshake, descriptor pressure, memory samples,
SQLite checks and differences from the Linux and earlier Keruba warnings.

The [timezone record](ubuntu-timezone-20261231.json) adds eight boots at
`ff628e5` and Linux 6.12.121. [PID 1 noticed both link replacements](../ubuntu/service.md#watching-the-timezone-file)
and recalculated the same 12 timers on each transition. The record includes
timer set digests, serial, guest and kernel hashes, and offline disk checks.
The original service record still includes the earlier setup warning.

The [cleanup record](ubuntu-cleanup-20261231.json) preserves a failed
timer-triggered cleanup on Arm and its reproduction on x86-64. At
`596c58c`, [two explicit starts](../ubuntu/service.md#temporary-file-cleanup)
of the installed unit passed in each of eight boots across the two
architectures, kernels and CPU counts.

## Anonymous address reservations

[Eight reservation cases](reservations-20261231.json) matched Linux on
both architectures with initramfs and Server kernels at `e724129`. Each
pair ran twice on one CPU, 16 boots in total. The
[probe](../reservations/README.md) includes a 96 MiB reservation, 33
spaced mappings, partial changes and a fork. It touches only selected
pages, so this measures address space behavior under a small physical
memory budget.

## Known differences

The [separate ledger](../known-differences/README.md) tracks three
default initramfs cases at `1ff99ef`. Both [AArch64](known-differences-20261231/aarch64/manifest.json)
and [x86-64](known-differences-20261231/x86_64/manifest.json) differed
from Linux when reading the data limit, changing the soft stack limit
and sharing an anonymous page across fork. Each case ran twice per
kernel at one CPU. An unexpected match requires review, as does a change
in the error. The [two subsequent stages](known-differences-20270101/)
preserve these review requests. The [limit probes](known-differences-20270101/limits/)
matched at `0740458`. At `d6b2b82` [all three cases](known-differences-20270101/shared/)
matched in all eight boots. The current runner requires those matches.

## Raw blocking calls

The [34-case comparison](blocking-20261231.json) ran two repetitions on
both kernels for each architecture and each of two profiles, 16 boots in
all. At `d7e2140` both Server builds returned the Linux values for all
34 cases. Each default build differed on one case, anonymous shared
`mmap`, which returned `EOPNOTSUPP`. The record keeps that difference
separate from the per-profile regression expectations. The [probe and
commands](../blocking/README.md) cover restart after a signal, short
transfers, zero-byte operations on pipes, timeout writeback, alternate
signal stacks and usage queries.

At `d6b2b82`, [all 34 cases](blocking-20270101.json) matched Linux in 32
fresh boots. Both profiles ran on both architectures at one and four CPUs,
twice per kernel. This includes the shared mapping on the default build.
The guest binaries and Linux images matched the original archive.

## Linux Test Project

The [first LTP run](ltp-20260930/README.md) pairs each of 82 commands
on Keruba with the same command on Linux for AArch64 and x86-64. It
includes all 328 guest consoles, a comparison table and replay instructions.
The [side-by-side table](ltp-20260930/history.csv) follows each command
through the fixes and an [independent repeat](ltp-20260930/README.md#independent-repeat)
on rebuilt images. A separate [reproduction of the first run](ltp-20260930/README.md#rebuilding-the-first-kernels)
confirmed the original results after rebuilding the old kernels.
Fresh runs on the [threaded kernel](ltp-20260930/README.md#threaded-kernel-regression),
after [membership changes](ltp-20260930/README.md#thread-membership-regression),
after [heap mapping changes](ltp-20260930/README.md#heap-mapping-regression),
at the [paired Server revision](ltp-20260930/README.md#paired-server-revision)
and after the [typed futex changes](ltp-20260930/README.md#typed-futex-regression)
matched Linux on all 81 comparable Arm commands and all 82 on x86-64.

The [Ubuntu Server syscall results](ubuntu-syscalls-2026-12-31.json)
record eight additional boots with the same kernels on one and four
CPUs. Ubuntu's Python [checks the data exchanged](../ubuntu/abi_guest.py)
through pipes, files and memory across a fork, as well as memory
statistics and clock queries. [Run these separately](../ubuntu/cloud.md#exercise-syscalls-from-ubuntu-python)
from the LTP profile.

## Ubuntu and Alpine on x86-64

The [Ubuntu record](x86_64-ubuntu-server-2026-12-31.json) and
[Alpine record](x86_64-alpine-2026-12-31.json) use QEMU 9.2.1 with
`pc-q35-9.2`, KVM, `host,-x2apic` and 512 MiB of guest RAM on an
AMD Ryzen 7 3700X running Ubuntu 25.04. Both use Linux 6.12.121. The
Ubuntu and Alpine runs used separate pinned Linux builds. The records
retain the launcher, kernel, initial disk and input digests as well
as per-boot CPU counts, observations and filesystem checks.

### Ubuntu

The Ubuntu Server 26.04.1 LTS cloud image booted on Keruba at `2ada175`
and on Linux. Both kernels reached interactive Bash under stock systemd
at one and four CPUs. The console reported 623 installed packages,
journald active and synced, masked and inactive SSH, and disabled
cloud-init. Python 3.14.4 saw the running kernel's Linux identity and
selected descriptor 255. It mapped all 33,117,904 bytes of the native
ICU data library, checked the ELF magic and compared the last page to
a separate file read. On handoff, `uname` reported `x86_64` and
`dpkg` reported `amd64`. Python used
`linux-x86_64`, `x86_64-linux-gnu` and
`.cpython-314-x86_64-linux-gnu.so`.

Four cross-kernel reboots repeated the console checks and saw the
previous boot's journal entry. The one-shot Python service logged the
current kernel identity. On both kernels the stock units warned about
the removed `CPUAccounting=` option. Keruba also logged warnings
about resource limits, cgroup options, netlink, timezone monitoring
and service IP firewalling. Linux reported that its BPF LSM hook was
unavailable. The per-boot warning lists preserve the differences.

At `96baac9`, Ubuntu Base completed twelve package boots across both
kernel directions and CPU counts. Each installing kernel built
`keruba-check` offline. Its peer read the package record and file,
purged the package, and returned a disk on which the original kernel
observed clean absence. Four more boots ran the reduced systemd
probe with glibc 2.43. The smaller systemd console also reached
interactive Bash with job control and an active journal on both
kernels at both CPU counts.

All 28 Ubuntu root boots shut down cleanly and passed offline
`e2fsck`. Linux additionally ran twelve journal verifiers on read-only
copies. It verified each active system journal and checked the
probe messages and shutdown entries. The handoff verifiers checked
both boot IDs and found the Python service message in the second
boot. They observed zero rotated files. Each verifier left its input
and copy byte-identical to the corresponding post-shutdown disk.

### Alpine

At `380c8d9`, Alpine 3.25.1 booted BusyBox init and OpenRC on one and
four CPUs. Each CPU count ran six boots with a clean filesystem check
after every boot. The sequence exchanged the same ext4 disk between
Keruba and Linux, grew the package set from 26 to 30, ran the installed
programs, removed the four packages and confirmed the original package
set and complete boot history. The observed program output includes
`jq`, `tree` and `ed`. The boot record covers the stock loader and
libraries used by these executables.

The [x86-64 program record](x86_64-alpine-programs-2026-12-31.json)
covers eight additional boots at `2ada175`. The [Alpine comparison](../x86_64/alpine/README.md)
checks the native musl interpreter, TLS, dynamic symbols, fork isolation,
and file mappings. The standalone mapper also checks private page
replacement and the end of a file. Both tests passed on both kernels
at one and four CPUs.

## Ubuntu Server on AArch64

The [Server observations](arm64-ubuntu-server-2026-12-31.json) cover the
`ubuntu-server-console` and `ubuntu-server-handoff` rows in the
[compatibility matrix](../linux-matrix.json).
[Keruba at `16a3ae6`](https://github.com/daeken/Keruba/commit/16a3ae6c59385b4e4001150a6d816d9064994d5c)
and Linux 6.12.121 each booted the same 2 GiB Ubuntu Server 26.04.1 LTS
image twice, once per CPU count. Each boot used a fresh writable copy.
The [local console](../ubuntu/cloud.md#what-changes-for-this-vm) starts
Bash after Ubuntu's basic services. Cloud-init and SSH are disabled.
This test does not cover an installer, remote login or the x86-64 port.

| In the guest | Keruba | Linux |
| --- | --- | --- |
| `uname -srm` | `Linux 6.12.121-keruba aarch64` | `Linux 6.12.121 aarch64` |
| CPUs | 1 and 4 | 1 and 4 |
| `systemctl is-system-running --wait` | `running` | `running` |
| PID 1, logging | systemd, journald active | systemd, journald active |
| Installed packages | 614 | 614 |
| Python runtime | 3.14.4 | 3.14.4 |

[The shell check](../ubuntu/cloud.md#compare-keruba-with-linux) also
compares the identity in `/proc`, brings a job to the foreground,
looks up libraries in the dynamic linker cache and exercises Python's
`select` on descriptor 255. Each guest maps the same 33,163,072-byte
ICU data library. It checks the ELF magic and compares the last page
to a separate file read. It writes one journal message and shuts down
through systemd. All four filesystems passed `e2fsck -fn` on the first
check and again during review. The `console` object retains the
observations, warnings and image hashes.

[Four further Linux boots](../ubuntu/cloud.md#read-the-journal-from-linux)
opened those disks read-only. Ubuntu's `journalctl --verify` reported
`PASS` for each journal. Each contained the expected message once,
before `Journal stopped`. For each case in `journal.boots`, the input
and both final hashes match the corresponding disk after shutdown.

### Rebooting the same Ubuntu installation

The [handoff test](../ubuntu/cloud.md#switch-kernels-between-boots)
booted a copy of each of those disks on the other kernel at the same
CPU count. Each guest saw the previous boot's journal entry. It then
ran an Ubuntu Python service through `systemctl`. The service output
followed the running kernel.

| First boot | Second boot | CPUs | Service output |
| --- | --- | --- | --- |
| Linux | Keruba | 1 and 4 | `Linux 6.12.121-keruba` |
| Keruba | Linux | 1 and 4 | `Linux 6.12.121` |

Each second boot repeated the console checks, shut down through systemd
and passed `e2fsck`. Four more read-only Linux guests verified the
four active and three rotated journals. Each pair of boot IDs matched
the serial observations. Both boots recorded orderly shutdowns. Only
the second boot recorded the service's Python message.

On all four reboots, `dpkg` reported `arm64`. Python selected
`linux-aarch64` and `aarch64-linux-gnu`, with the extension suffix
`.cpython-314-aarch64-linux-gnu.so`. No systemd generator failure
appeared on the console.

An [earlier run](https://github.com/daeken/Keruba/blob/d66831fa03456557c1cf1b17053db0bbf565b202/compat/results/arm64-ubuntu-server-2026-12-31.json)
recorded several generators exiting with status 127 on Keruba even
though `systemctl daemon-reload` succeeded. Sharing the already loaded
part of a library [fixed the allocation failure](../../docs/linux-initramfs.md#process-and-abi-boundary).
The [handoff test](../ubuntu/cloud_handoff.py) now rejects those messages.

The `handoff` records link each starting image to the corresponding
`console` disk by SHA-256. The `handoff_journal` records link each
shutdown disk to its verifier and report the number of rotated files.
`python3 -B -m unittest compat/test_linux_matrix.py` checks those links
without requiring the local VM artifacts.

## Alpine on AArch64

The [OpenRC observations](arm64-alpine-2026-12-31.json) and
[program observations](arm64-alpine-programs-2026-12-31.json) cover three
AArch64 rows in the [compatibility matrix](../linux-matrix.json). The
x86-64 gate still uses its existing 19 cases. These measurements use the
same AArch64 Linux 6.12.121 Image, QEMU 11.1.4 and Keruba disk kernel.
The mapping program uses Keruba's separate initramfs build.

### Disk root

The [OpenRC sequence](../alpine/README.md#repeat-the-disk-exchange) runs
six boots at one CPU and another six at four. Both start with the same
64 MiB root built from pinned Alpine inputs. Each subsequent record
contains the previous disk digest, the new disk digest and the final
line of a successful five-pass filesystem check. The first boot starts
at 26 packages, installs four, and leaves 30. Keruba runs the programs
again after reboot. Linux consumes that installation and removes it.
Linux then installs the same packages, Keruba removes them and Linux
confirms the original list.

The recorded observation hash covers the checked lines of the shell
session. It includes the kernel name, CPU count, installed files and
boot history. Compare the corresponding expected stage, since these
values intentionally differ between boots. The [reviewer](../alpine/check.py)
checks the serial frames, process result, QEMU command, exact shell input
and filesystem again. It retains raw captures locally. The guest has no
NIC. The [SSH console](../alpine/README.md#local-ssh-console) uses separate
disposable disks with an explicit local network.

### Programs

[Eight boots](../alpine/programs.py) use two different user programs.
Each runs once under each kernel at one and four CPUs. The inputs for
one and four CPUs have identical digests within each program. The
dynamic program runs under musl on a read-only Alpine root. It reports
the same sequence of assertions and the shell sees exit 73. The raw
mapper runs as PID 1 and reports `file-mmap-ok`. Keruba reports wait
status zero. Linux reports the zero exit code as it stops on PID 1
termination. This is the expected end of the freestanding probe.

The [program reviewer](../alpine/README.md#isolate-program-loading)
rechecks the input and output hashes, CPU counts, commands and exit
status. The differing serial hashes include kernel and timing diagnostics.
No claim about other loaders, shared-memory threads, unrestricted package
operations or native hardware follows from these cases.

## x86-64 on q35

The [userspace record](x86_64-2026-12-31.json) and
[storage record](x86_64-ext4-2026-12-31.json) use source revision
`00fb8e2`, Rust 1.100.1, x86-64 Linux and a Ryzen 7 3700X.
The [guest recipe](../x86_64/README.md#build-the-reference-inputs)
reproduced all seven pinned outputs. Ubuntu Clang and LLD 18.1.8 built
the native guest probes. QEMU 9.2.1 used `pc-q35-9.2`, KVM,
`host,-x2apic` and 512 MiB of guest RAM. KVM executed guest instructions
on the host processor. QEMU provided the board and devices.

The QEMU field in the records hashes the launcher, which sets the private
library and firmware directories and directly executes QEMU. These are
the measured SHA-256 values.

| Input | SHA-256 |
| --- | --- |
| Launcher | `88fb2f499f4851e7eb66fbac5f9e9e337202c3d108b482cae010c8d895f66b59` |
| QEMU executable | `18f4d767e5ad356d8f76d2ea57ed3d99409b800043002e28ef35d472a7f05371` |
| SeaBIOS `bios-256k.bin` | `1a9ea4f17bcfb27bda5728e2c21d9fa074cf7947b9b4910bb28213a735c96735` |
| PVH option ROM | `1703b779814fc0c701dd648032e10dc758767a8dd85b37a7c52b7349f5e52f81` |

All 34 userspace checks passed review. The serial and network plans
each ran 29 smoke boots at one CPU and 31 at each of two, three and
four CPUs. Those **244 boots** include 12 dedicated SMP boots. At four
CPUs Keruba recorded 148 migrations on serial and 143 with VirtIO.
Both runs collected three outstanding worker contexts at shutdown.

The paired BusyBox corpus adds **32 boots** across the same eight
profiles, twice per kernel. All 21 cases matched, including raw streams,
termination and expected filesystem effects. On every boot, Ctrl-C
after 100 ms, the subsequent command, `false` and shell exit 7 matched
the expected transcript. Four further cases checked a script initrd
packed by system cpio, BusyBox init, task names and file metadata.

The SSH checks include a shared temporary key-bearing archive, concurrent
command and PTY sessions on one and four CPUs, 25 successive logins
on Keruba and a four-boot data exchange. The installer exchanged an
application archive with Linux in a seven-boot sequence at one CPU and
again at four CPUs.

The extra immediate-interrupt test passed 500 iterations on each
kernel. In a separate run of `e09ad0e` with prebuilt probes,
Linux returned `\r\n^Ckeruba$ ` at zero-based iteration 486 instead
of `^C\r\nkeruba$ `. That run failed one of its 34 checks. Keruba
passed all 500 iterations. Both forms remain distinct in the tests.

The [signal record](x86_64-context-2026-12-31.json) binds the
[additional runner](../x86_64/README.md#compare-signal-delivery-and-preemption)
at `7851636` to the userspace record. All 32 boots returned the
same three success markers and exit codes. The checks cover signal
delivery on the ordinary and alternate stacks, the interrupted register
image, context restoration and preemption of two syscall-free loops.

The disk record uses one freshly built kernel for all four CPU counts.
Its digest matches `kernels.disk.Image` in the userspace record.
Each CPU profile includes 39 guest workloads on classic, modern and
journaled disks. Each had 100 Keruba boots, 94 Linux boots, 190 clean
filesystem checks and four intentional interruptions requiring recovery.
The host passed 265 ordinary Rust tests, all 15 fixture-dependent tests,
seven formatter tests and five offline filesystem checks. See
[the reproduction commands](../x86_64/README.md#run-and-review-both-complete-suites).

The [round trip](cross-ext4-2026-12-31.json) at `10703a9` records seven
more boots of a single journaled volume. AArch64 Keruba created a sparse file,
a hard link, a relative symlink and a copy of its BusyBox. After Linux
checked the volume, x86-64 Keruba renamed the directory, appended through
the hard link and copied its own BusyBox. The two Linux guests appended
through the symlink and the original file. Both Keruba guests checked
both executable digests and the shared data. All seven filesystem checks
passed. All three read-only boots preserved the entire image digest.

Run `python3 -B compat/test_linux_matrix.py` to check the published
records and their JSON Pointers. It compares the ARM and x86 batch
results, exact interactive sessions, SSH streams and ext4 effects.
Three workloads size files using native BusyBox. The tests account for
the different binary lengths, cache copy counts and block placements.
Use the [raw reviewers](../x86_64/README.md) for the boot logs, disk
images and commands. Compact records cannot replace those checks.

## AArch64 userspace

The [one-CPU network record](arm64-2026-12-31.json) covers all 29
`--network` checks at `63e70f5`. The [separate SMP record](arm64-smp-2026-12-31.json)
uses those two kernel images. It covers the 12 dedicated SMP boots.
The combined interactive `--network --smp` run at `c0d8772` failed
the Linux reference on two and four CPUs.

The [earlier integrated record](arm64-2026-12-30.json) is the 32-check run
`check-smp-02` recorded at `b64cf0e`. The suite has since grown to 42
checks. See the [development log](../../docs/progress.md#multi-cpu-execution)
for later comparisons, including the failed Linux reference boots.

The [matrix](../linux-matrix.json) points into the JSON record using
JSON Pointers. Each row covers the named cases only. The record contains
stream bytes in hex for small cases, EOF, wait results, declared file
effects, seeds, tool versions, image and input digests and the hashes of
the external manifests. For SSH it gives byte counts and SHA-256 digests
of the matched streams. `ssh.pty_transcript` contains the complete ASCII
terminal exchange with CRLF preserved, including both Dropbear names
and executable paths.
Key-bearing archives and private keys are excluded.

With [the pinned inputs](../../docs/linux-initramfs.md) installed locally,
choose a fresh directory and run the following from the checkout root.

```sh
run="$HOME/keruba-oracle/paired-review"
python3 -B scripts/linux_check.py --network --smp --out "$run"
python3 -B compat/review-linux-check.py "$run" > "$run/observations.json"
python3 -B compat/test_review_linux_check.py "$run"
```

The reviewer requires a successful complete run and the original sources,
tools and raw files in place. It rechecks the Linux and Keruba transcripts,
the command lines and hashes, and the independent SSH, login and probe
checks. It rebuilds the expected serial initrd, each probe archive and
the separate paired task-name archive from the retained executables.
For both the PID 1 and filesystem transcripts it checks the saved input
script and expected bytes, each of the four QEMU commands, raw serial
output, exit status and poweroff. For SSH it checks the pinned binaries
and reconstructs the QEMU and client commands for each boot. A different
host, system cpio metadata, ephemeral credentials and fresh run paths can
change digests between experiments. Use one archive
within each comparison. Keep the original run directory outside Git.

With `--smp`, the reviewer compares the full BusyBox observations across
all four processor counts, checks that one- and four-CPU guest probes
used the same programs and archives, and replays the standalone SMP
parser against each retained serial log. It checks the commands and
transcripts of overlapping SSH sessions at both processor counts.

The last command checks the original run before and after trying
altered observations in memory. These include a missing boot, a wrong
guest result with a matching checksum and wrong terminal and executable
paths shared by all four SSH boots. All alterations must be rejected.

With `--stress`, the reviewer also requires the 25-login series and both
500-iteration immediate-interrupt tests. Without that flag these metrics
are null. A failed run cannot be substituted for a passing record. See
[the log](../../docs/progress.md) for observed Linux timing failures.

## Standalone SMP probes

The [latest](arm64-smp-2026-12-31.json) and [earlier](arm64-smp-2026-12-30.json)
six-program records cover the dedicated
[SMP archive](../../docs/smp.md#run-and-measure). Each uses the schema
`keruba-arm64-smp-probes/1` and identifies a successful network run by its
manifest digest. The twelve fresh boots in each record are separate from
the interactive comparisons and stress checks.

To reproduce it, choose two empty output paths. On the development Mac
with the pinned inputs, run

```sh
base="$HOME/keruba-oracle/smp-base"
probes="$HOME/keruba-oracle/smp-probes"
python3 -B scripts/linux_check.py --network --out "$base"
python3 -B scripts/linux_smp.py --kernel "$base/image.Image" \
  --network-kernel "$base/network.Image" \
  --image "$HOME/keruba-oracle/6.12.121/out/Image" \
  --busybox "$HOME/keruba-oracle/m4-busybox/build/busybox" \
  --clang /opt/homebrew/opt/llvm/bin/clang --out "$probes"
python3 -B compat/review-linux-check.py "$base" --standalone-smp "$probes"
python3 -B compat/test_review_linux_check.py "$base" --standalone-smp "$probes"
```

The reviewer first requires the entire network run to pass. It then
checks that the three kernel binaries, QEMU and BusyBox match that run.
It rebuilds the SMP archive from the saved probes, checks every command
and parses every raw boot log with the same checks as the integrated
runner. A failed network run still fails the review.

## Persistent ext4 storage

The [ext4 suite](../ext4/CHECK.md) ran from two clean checkouts.
Both passed all 44 applicable checks. Each record gives the reasons
for five format-specific skips.

| CPUs and record | Commit | Keruba boots | Linux boots | Clean guest checks | Forced interruptions |
| --- | --- | ---: | ---: | ---: | ---: |
| [One](arm64-ext4-1cpu-2026-12-31.json) | `3bd600d` | 100 | 94 | 190 | 4 |
| [Four](arm64-ext4-2026-12-31.json) | `552967c` | 100 | 94 | 190 | 4 |

The two builds produced byte-identical kernel images. Source, harness
and tool digests agreed. The measured effects in all 44 checks agreed
when comparing the `runs` fields other than digests. Each forced power
cut had to leave the disk marked for recovery. The five separate host
checks are in `runs.host`.

The [matrix](../linux-matrix.json) refers to `runs` by JSON Pointer.
For example, `journal-capacity` records byte counts, `journal-publish`
records the namespace probe and `journal-recovery` records the recovery
images. `native-tests.fixture_passes` tracks the Rust tests skipped by
the ordinary host run and exercised with real disk fixtures. The
reviewer checks the recorded build, source and tool digests, guest
commands, log contents, disk hashes and offline checker output. The
compact record omits local paths, raw images and logs.

Use a clean checkout of the tested revision and the
[pinned offline inputs](../ext4/README.md). Choose a fresh directory.
The disk tests add modern VirtIO block to the AArch64 QEMU machine
and use a fixed starting clock. No network device is needed.

```sh
run="$HOME/keruba-oracle/ext4-four"
python3 -B scripts/linux_disk_check.py --all --cpus 4 --timeout 600 --out "$run"
python3 -B compat/test_review_disk_check.py
python3 -B compat/review-disk-check.py "$run" > "$run/observations.json"
```

For the one-CPU run, use a new output directory and replace `--cpus 4`
with `--cpus 1`. Compare observations and counts. A new run can have different
disk and log digests. The separate [installer](../ext4/INSTALL.md)
and [SSH data volume](../dropbear/README.md#shared-ext4-data-disk)
checks have their own manifests.
