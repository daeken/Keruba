# Keruba development log

30 December 2026 · Started on main at `b5a64d3`. The original handoff and
status review stay local. Pinned inputs live under `~/keruba-oracle/`.
Raw disk evidence stays outside Git under `target/integration/`.

The two 1 January reports cover different snapshots. The
[project overview](../output/pdf/keruba-status-2027-01-01.pdf) describes
the boot process, early LTP results and December review. The
[threading and storage update](../output/pdf/keruba-threading-update-2027-01-01.pdf)
covers the current Server scheduler, the interrupted USB disks,
separate server timeouts and the proof run for `b216ca6`.

The Linux personality runs on [AArch64](smp.md) and [x86-64](x86-linux.md)
with one to four QEMU CPUs. CPU 0 owns kernel services. Independent
processes can run in parallel. On Server, [two threads from one address
space](smp.md#paired-user-entry) can also run together. Both stop before
either enters a system service. See the [multicore results](#multi-cpu-execution)
and [open work](#boundaries-and-next-work).

The [comparison at `b216ca6`](../compat/results/README.md#combined-thread-comparisons)
passed all 320 boots on both architectures after the change to
[interrupted calls](../verification/futex-wake/README.md#restoring-registers-on-interruption).
In [eight extra boots](../compat/thread-interrupt/README.md#timed-waits-with-an-ordinary-signal-handler)
the signal handler ran without `SA_RESTART`. Linux and Keruba returned
`EINTR` for three timed waits in each boot.

The [comparison at `bee1222`](../compat/results/README.md#combined-thread-comparisons)
passed 320 guest boots on Arm and x86-64 with one and four CPUs. It
added [six futex cases](../compat/thread-futex2/README.md). With a
restartable signal handler, the newer timed wait checks the value
again where the older interface returns `EINTR`. The Linux controls
caught an incorrect test expectation before we changed Keruba.

## Physical hardware

The [first serial probe](../compat/results/xavier-20270101/README.md)
ran at EL2 on a Jetson AGX Xavier. Sixteen minutes later, the
[first full kernel attempt](../compat/results/xavier-20270101/kernel/README.md)
reached an interactive BusyBox shell. The Tegra194 used its serial
mailbox in both directions, the physical timer interrupted EL0, and
PSCI returned the board to CBoot. We verified the entire session
against two matching copies of the serial recording.

The first shell ran on one CPU. Fourteen minutes later the
[first multicore test](../compat/results/xavier-20270101/smp/README.md)
ran user code on four physical CPUs across two clusters. All four
took timer interrupts. Three workers were still active at shutdown,
and Keruba collected and parked all three before returning to CBoot.
Both repeat boots passed the same tests.

The [Xavier build](../kernel/xavier/README.md#multicore-test) boots
Alpine 3.25.1 from a RAM filesystem. A later test touched and checked
30 GiB twice and [held a million files in one directory](../compat/results/xavier-20270101/memory/README.md).
On the [storage boot](../compat/results/xavier-20270101/alpine-drives/README.md)
Alpine saw all 42 eMMC partitions and the single NVMe partition as
read-only block devices. All five sample reads matched Ubuntu.

The [first wired session](../compat/results/xavier-20270101/ethernet/README.md)
negotiated gigabit Ethernet, acquired a DHCPv4 lease, fetched a message
from a Mac Studio over HTTP and returned a 128 KiB binary intact.
The driver shut down with no reported drops or transmit errors.

On January 2 the [Xavier hardware tests](../kernel/xavier/README.md)
covered writable eMMC, eight Carmel cores and UTC across warm reboots.
The HD60 Pro captured a [moving test card](../compat/results/xavier-20270101/hdmi/monitor/README.md)
through the real HDMI cable. Keruba then [identified the integrated
GV11B](../compat/results/xavier-20270101/gpu/discovery/README.md) and
started its independent copy engine at `d3663a1`. No jobs were submitted
in those first three GPU boots. The [next image](../compat/results/xavier-20270101/gpu/copy/README.md)
submitted the first CE2 job. The GPU copied 64 bytes and wrote the
expected fence. A second test verified every pixel of a 32×32 image
drawn by two CE2 fills. On the following boot, [the GPU drew a
sunset](../compat/results/xavier-20270101/gpu/sunset/README.md) directly
into the live display surface. The board checked all 2,073,600 pixels,
captured the result over HDMI and restored the original boot picture.

On the same board, Mesa drew the [first hardware Vulkan
triangle](../compat/results/xavier-20270101/gpu/nvk/README.md). A
[Weston session](../compat/results/xavier-20270101/gpu/wayland-refresh/README.md)
on kernel `9cf4002` ran Wayland clients with hardware Vulkan and OpenGL ES.
The HD60 Pro recorded 64 distinct samples of the jellyfish on HDMI.

The NVIDIA libraries took another path through the Tegra interfaces.
[Boot 127](../compat/results/xavier-20270101/gpu/cuda/keruba-127.txt)
identified the GPU. On [boot 137](../compat/results/xavier-20270101/gpu/cuda/README.md)
kernel `93e78ddd` ran our CUDA 10.2 vector addition four times. Each fresh
process got every answer right. A separate Vulkan compute run passed
afterward. The queue dispatcher still waits for each hardware batch.

On [boot 138](../compat/results/xavier-20270101/gpu/cuda-tide/README.md)
CUDA and the native Wayland compositor shared the GPU. A 240-frame
animation of a knot over water rendered in 10.31 seconds offscreen.
The direct Wayland client took 22.02 seconds in its rendering loop.
It got a frame callback and buffer release for every image. The [HDMI
recording](../compat/results/xavier-20270101/gpu/cuda-tide/cuda-tide.mp4)
has 63 distinct images in 64 samples. An independent run produced the
same SHA-256 as Ubuntu over all 497,664,000 source bytes.

On 2 January, [Weston](../compat/results/xavier-20270101/gpu/desktop-threads/README.md)
and [Sway](../compat/results/xavier-20270101/gpu/sway-trio/README.md)
each ran three GPU applications together. After the earlier Sway freeze,
`8eeeeb80` replaced the 64-object DRM limit with a growable table. Boot
157 reached 75 objects in the compositor and 1,027 in a separate test.
The 1080p HDMI capture showed the three windows moving together in 26
of 63 sample intervals. The CUDA client verified the second 120 frames
against the first 120. These runs still serialize GPU work.

Boot 158 at `eb5d38bc` stopped on the first eMMC filesystem write. The
guest refused the mount. Ubuntu checked the guards and ext4, and the
test disk matched boot 157 byte for byte. The framebuffer-close change
passed 1,142 host checks and the two-boot QEMU rehearsal. Boot 159
tried an idle command and data reset. The same write timed out again.

On boot 160, `25cbeec8` [calibrated the eMMC pads](../kernel/xavier/README.md#alpine-on-a-guarded-emmc-extent)
before the first write. That write completed in 42.7 ms and Alpine
started. Sway closed its framebuffers without the previous warnings.
The [packaged demo](../compat/results/xavier-20270101/gpu/sway-showcase/README.md)
ran twice with HDMI capture. Both runs verified 420 Vulkan buffer
attachments, a minute of OpenGL ES and the same 240 CUDA frames.
Both the default Vulkan and OpenGL ES demos also ran with an
empty input seat after the CUDA paths were removed. Sway still
logged timeouts while resizing windows.

Calibration alone did not prevent another eMMC timeout on boot 162.
On [boots 163–168](../compat/results/xavier-20270101/emmc-first-write/README.md)
the kernel waited longer while the host still reported an active write.
All six reached Alpine and passed the post-boot checks. Two completions
arrived after the previous 500 ms cutoff. Keruba never reissued the
write. Ubuntu's own kernel crashed once on its return after boot 161.
It restarted and the disk checks passed. The cause remains open.

[Boots 169 and 170](../compat/results/xavier-20270101/gpu/scanout/README.md)
compared two ways to prepare a 1080p frame. Converting pixels as the
driver read each pinned page saved 0.907 ms per frame at the median.
The GPU copy took about 2.60 ms in both runs. Direct KMS throughput
rose 12.6% at the median of five runs per boot. The seven reference
images, two paced flip trials and Weston terminal check passed on both.
[Boot 171](../compat/results/xavier-20270101/gpu/sway-showcase/README.md)
ran the faster path under Sway with Vulkan, OpenGL ES and CUDA. The
HDMI samples showed all three moving. The compositor still logged
six layout timeouts and an input delay of 44 ms.

Before that session Alpine wrote an [8,389,156-byte test file](../compat/results/xavier-20270101/emmc-first-write/README.md#larger-file-on-boots-171-and-172).
Ubuntu verified its digest. The host Mac compared all bytes to the
expected payload. Boot 172 read it back from eMMC, verified it twice
and removed the test file. The guards and ext4 checks passed again.

[Boots 173 and 174](../compat/results/xavier-20270101/gpu/offline-desktop/README.md)
used a 124 MiB Alpine root on NVMe. One command ran Sway, Vulkan,
OpenGL ES and CUDA from local files. All 64 HDMI samples differed.
On the next boot Alpine found its saved marker and ran Sway and
Weston separately, then the two Mesa clients without CUDA. Both
sessions restored the original HDMI image. Ubuntu checked all 31,746
pages against the SSD and verified the guards and ext4 on each return.

[Boots 175 and 176](../compat/results/xavier-20270101/gpu/serial-desktop/README.md)
put the serial keyboard in control of the desktop. The first HDMI
shortcut discarded a partial file. Repeating short writes fixed it.
Keruba installed the update on its own NVMe root, then read it back on
the next boot. Typing, editing, focus changes and fullscreen worked.
The card caught the Vulkan cube and OpenGL ES jellyfish running with
three terminals. Sway still recorded ten layout timeouts and libinput
reported delays of up to 81 ms.

## Building inside Keruba

The [first empty-cache cycle](../compat/results/bootstrap-20270101/cold-first/README.md)
at `d2cdfb4` downloaded and checked all eight crates for each build.
We ran x86-64 with KVM and emulated Arm on the same host. Both
successive Keruba releases matched the Linux controls, down to the
last byte of 1,024,000 on Arm and 1,253,016 on x86-64. The
second kernel on each machine ran all 51 positive proof configurations.

The [empty-cache run](../compat/results/bootstrap-20270101/cold/README.md)
at `e98c618` passed on AArch64 and x86-64. Each guest used DNS, cloned
the pinned revision from GitHub and downloaded all eight locked crates.
Both generations matched their Linux control byte for byte. The rebuilt
kernels ran all 52 positive proof configurations. Arm passed 584 Rust
tests and x86-64 passed 592. The four sets of eleven ext4 images matched.
A second Arm run under [software emulation](../compat/results/bootstrap-20270101/cold/README.md#repeat-the-arm-run-on-an-x86-64-host)
produced identical release bytes and proof counts.

The [full verification command](../compat/results/bootstrap-20270101/cold/README.md#the-arm-run-in-one-boot)
then finished in one offline Arm boot. The self-built kernel matched
Linux on every case in the 38 linked suites, including 1,399 rejected
changes and 951 native tests. The standalone checks matched too.
The x86-64 kernel matched the same control in seven batches.

We [edited the source on Arm](../compat/results/bootstrap-20270101/cold/aarch64/edit/restore.serial.txt)
and [on x86-64](../compat/results/bootstrap-20270101/cold/x86_64/edit/restore.serial.txt),
booted both changes, restored the file with Git and recovered the
original kernel bytes. The [interactive workspace](../compat/bootstrap/README.md#work-in-the-rebuilt-kernel)
kept a new Rust program across offline reboots.

A [one-line rebuild](../compat/results/bootstrap-20270101/full/x86_64/README.md)
at `3f38da8` changed the version string in a disposable guest. We
picked the label after building the reference. The modified kernel
printed `Keruba rebuild 010bdc8f44135464` in uname and procfs. That
same guest restored the original file with Git and recompiled it.
The output matched the initial kernel byte for byte. The restored
kernel booted with a clean checkout. All three boots ran offline.

A follow-up x86-64 trial started with an empty Cargo home and no
GitHub entry in the hosts file. The guest resolved the public hosts,
cloned `3f38da8` and fetched all eight dependencies with the expected
checksums. Its output matched the 1,235,432-byte Linux control.
The [developer networking notes](../compat/bootstrap/DNS.md) explain
why the glibc resolver needed batched UDP sends and IPv4 error reports.

The [same-revision comparison](../compat/results/bootstrap-20270101/README.md)
at `4f701da` passed on Arm and x86-64. A Linux guest built the first
kernel on each architecture. Two fresh Keruba builds reproduced it
byte for byte. We booted both second-generation kernels offline,
compiled a new Rust program, and verified all 51 proof configurations
on each. The full set of results agrees with native Linux.

Separate boots compiled and ran the default Rust tests. On Arm, both
the [Linux and Keruba guests](../compat/results/bootstrap-20270101/aarch64/native/README.md)
passed 560 tests and skipped 15. The two Arm test executables matched
Linux byte for byte. We used hardware virtualization for the Arm build
and proof chain and software emulation for the additional test boots.

### First builds

The [Arm chain](../compat/results/bootstrap-20270101/arm-first/README.md)
at `867a47b` matched Linux on both native rebuilds, then booted the
second kernel offline and ran a new Rust executable. The macOS seed
had different bytes from the Linux and Keruba builds. The
[replay procedure](../compat/bootstrap/README.md) now uses a Linux
guest as the seed on both architectures and checks both release output
and copied kernel after every build.

The [first uninterrupted x86-64 runs](../compat/results/bootstrap-20270101/first/README.md)
built `d421afa` in two successive x86-64 Keruba guests and in a Linux
control. All 1,235,432 bytes matched. The second guest-built kernel booted
with outbound networking disabled, compiled a Rust program and ran it.
The first in-guest Verus trial used the same revision. It checked the
standard user range proof with 15 verified items and no errors.

Earlier on 1 January the x86-64 developer guest fetched `7efa0f6` from GitHub
over HTTPS with Git 2.48.1, passed `git fsck --full` and had a clean
checkout. The base ext4 image contained an empty work directory, Debian
tools, public certificates, the stock Rust 1.100.1 compiler, and the
Cargo registry index and archives for the offline build. Linux built
that checkout inside the same QEMU machine and matched a native Linux
build byte for byte.

The first Keruba link needed more room for open executables. It also
exposed a valid ELF layout where the only thread-local data is zero
initialized. The loader now checks the mapped source of the initialized
prefix separately. The developer VM reads whole ext4 extents during
library loading. A version query that timed out after 50 seconds took
about two seconds with batched reads on the same smaller test guest.
The standard profiles keep their RAM and networking limits.

The Arm developer guest now checks for 3 GiB of contiguous RAM in
the device tree. In a four-CPU test, a process mapped memory above
4 GiB, migrated to CPU 1 and read it back. The developer profile accepts
the generic Armv8 CPU description from QEMU with Hypervisor.framework.
The regular 512 MiB profiles still use Cortex-A72.

Ubuntu's static Arm BusyBox has five indirect function relocations.
The loader accepts complete, native, symbol-free IRELATIVE entries
and leaves resolution to glibc startup. With that change the Mac
ran Git 2.53.0, rustc and Cargo 1.100.1 on Arm Keruba. Git and the
Linux control read the same HEAD from GitHub over HTTPS. Both used
fresh ext4 disks and passed read-only filesystem checks afterwards.

At `4f701da` the x86-64 guest built its own
[unit tests](../compat/results/bootstrap-20270101/x86_64/native/README.md)
with Cargo and ran them offline. With 96 MiB reserved per compiler
thread, launching the test linker failed with `ENOMEM`. One code
generation unit and an 8 MiB compiler stack let it finish. The test
step then ran on the larger stack. Linux and Keruba agreed on every
enabled result and produced identical 8,611,832-byte and 10,317,040-byte
test executables.

The [x86-64 opt-in run](../compat/results/bootstrap-20270101/x86_64/ext4/README.md)
supplied the missing ext4 inputs for the same test program. All 15
passed, bringing the total to 583 distinct tests. Five ordinary disks
and six journal snapshots matched Linux byte for byte. On the first
boot attempt the disk test's machine lacked the VirtIO NIC required
by the developer profile. The [recovery runner](../compat/bootstrap/EXT4.md)
now provides the NIC and entropy source while keeping QEMU's outbound
network restricted. All 14 comparison boots passed.

The [Arm follow-up](../compat/results/bootstrap-20270101/aarch64/ext4/README.md)
passed the same 15 fixture cases. Its library test binary ran 302
default tests and all 15 opt-in tests. Adding 258 kernel tests gives
575 distinct passes. We compared all eleven output files with those
from the x86-64 run and found them byte-identical.

### Proofs for the larger guest

The [x86 bank proof](../verification/x86-banks/README.md) now checks the
31-bank configuration as well as two and four banks. The [recycling
proof](../verification/frame-ids/README.md) and host tests cover the
wider indices. The [range](../verification/range/README.md) and
[copy](../verification/space/README.md) proofs cover the high mapping
area and supervisor gap. The hardware mapping, withdrawal acknowledgments
and accuracy of the page observations are separate obligations.

The [first full guest run](../compat/results/bootstrap-20270101/verus-first/README.md)
at `14ff1b1` used the ELF produced inside Keruba. It completed all 50
positive Verus cases offline, matching native Linux on every case and
count. The 2,094 total includes repeated checks of shared code in
different configurations. This run preceded the Arm descriptor proof.

[The guest verifier runner](../compat/bootstrap/prove.py) invokes the
Linux verifier and solver with one worker. It checks the shared
memory rules and both descriptor formats by default. The
[Arm extension](../verification/arm-bootstrap/README.md) covers the
27 additional banks and uses 52 Verus checks. `--full` also runs the other positive proof cases.
The full host gate still runs the native tests and mutation checks.

The [x86-64 replay at `4f701da`](../compat/results/bootstrap-20270101/README.md)
ran all 51 positive cases, including the Arm extension, on the second
self-built kernel. The case names and all 2,146 verified items matched
a separate native Linux run. Each of the three release builds produced
the same 1,235,432-byte kernel. All four boot disks passed read-only
ext4 checks.

## A longer threaded service on 1 January

The [SQLite comparison](../compat/results/thread-steady-20270101/README.md)
ran 64 batches in each writer process on Ubuntu Server. Arm and x86-64
used one and four CPUs each, with QEMU disk timing both on and off.
The same 256 rows and 66 journal messages survived all 16 disk-backed
handoffs between Linux and Keruba. A four-boot RAM-backed pilot also
passed. This test uses clean shutdowns. It leaves process failure to
the [shorter recovery case](../compat/threads/README.md#recover-a-sqlite-log-after-the-writer-exits).

An [earlier Arm run](../compat/results/thread-steady-20270101/monitor/README.md)
stopped after both writers had verified their data. The guest shut
down but QEMU did not exit before the host deadline, so the run is
excluded. We now keep the private monitor socket open until QEMU
confirms its quit command. The repeat finished with the same deadline.

In [16 more boots](../compat/results/thread-steady-20270101/interval.md)
we sampled the writer disk before the host requested the service and
after the service returned, before asking journald to sync. Across
the four runs per kernel, the virtual disk recorded 905.8 MiB of
writes on Keruba and 49.6 MiB on Linux during those intervals.
All eight boots that read the results on the other kernel passed.
These byte counts include filesystem metadata and other processes.
They measure requests from the guest. The physical drives can see
a different amount of traffic.

## Host storage on 1 January

The [four Ubuntu mount timeouts](../compat/results/thread-mount-rejected-20270101/README.md#where-the-disk-images-lived)
came from one Linux host with a local ext4 volume on RAID10. They are
separate from three Arm boots that lost their
[external drive](../compat/results/thread-mount-rejected-20270101/README.md#when-the-volume-disappeared).
[Every stopped server disk](../compat/results/thread-mount-rejected-20270101/changed-bytes.json)
changed at just the ext4 recovery bit and superblock checksum.
The host samples, launch hashes and console hashes let us identify
the original runs. They leave the latency of individual guest requests
unknown. We kept the stopped disks. The [repeat runner](../compat/diagnostics/mount_repeat.py)
uses new private copies and checks each starting hash.
[All four repeats](../compat/results/thread-mount-rejected-20270101/README.md#four-repeats-on-the-same-array)
passed on the same RAID array, one guest at a time. Each new disk
passed a read-only ext4 check. All four original disks still matched
their post-failure hashes. We cannot attribute the timeout to a single
cause from the host counters.

In [four additional boots with QEMU timings](../compat/results/thread-mount-rejected-20270101/README.md#timing-the-virtual-disk),
each virtual disk completed one flush in the 2–5 second interval. All
other flushes took less than a second. The device reported no failed
requests. We do not have these measurements for the original failures.

We compared [syncing a new host copy with pausing before launch](../compat/results/thread-mount-rejected-20270101/README.md#preparing-the-private-disk-before-launch).
Five synced disks had zero guest flushes lasting a second or more out
of 1,174. Each of the five pause controls had one, among 1,165 flushes.
The [Server launcher](../compat/ubuntu/cloud_check.py) now syncs the
new private copy before writing a launch record. A host error stops
the test before QEMU starts. The diagnostic runner can still select
the original behavior for comparison. No guest deadline changed.

We then [measured the first flush](../compat/results/thread-mount-rejected-20270101/README.md#measuring-the-first-flush)
of each workload with and without a host sync. In all eight boots
the first sample with a completed flush showed exactly one write
and one flush. The recorded duration of the first flush fell from
2.94–4.18 seconds to 31.5–46.8 milliseconds. No later flush took as
long as one second. The earlier failures remain unexplained.

A [controlled comparison](../compat/results/thread-mount-rejected-20270101/delay/README.md)
on x86-64 used a fresh disk per boot. The test device completed a
write and waited three seconds before replying. In another boot it
completed the first flush and delayed its reply by 32 seconds.
Keruba identified a write timeout after two seconds and a flush
timeout after 30 seconds. Both disks matched the original stopped
image byte for byte. The other two boots passed the compression
workload and filesystem checks.

Using the [three earlier kernels](../compat/results/thread-mount-rejected-20270101/delay/README.md#three-four-cpu-kernels-without-the-operation-name),
both delays reproduced each original console and stopped disk exactly.
The two controls completed the planned application in all three cases.
We checked all four original disk hashes again after the 16 boots.

We also [checked copies of the interrupted disks](../compat/results/thread-mount-rejected-20270101/README.md#what-survived-on-the-external-drive).
The retained base matched the published hash. Journal recovery was
sufficient for both Keruba copies. The Linux copy still had incorrect
free-block and free-inode counts. The read-only checker printed both
discrepancies and exited zero. A [regression test](../compat/ubuntu/test_cloud.py)
feeds that actual output through both host modes of the Ubuntu checker.
Both reject it. A separate repaired copy passed a fresh read-only check.

On [four fresh internal SSD copies](../compat/results/thread-mount-rejected-20270101/README.md#repeating-the-workloads-on-the-internal-ssd),
the laptop ran the original workloads without another disk error. Each
new disk passed the read-only check. One older Keruba boot remained
a failure because systemd reported that its cleanup service received
SIGTERM during shutdown. Repeating that same boot passed. The saved
evidence keeps both results.

## Rerunning the review checks

At `e740d5b` the combined Arm network and SMP run passed 43
checks. The second four-CPU Linux boot lost its Ctrl-C echo at byte 87
and the runner skipped the paired check. This remains a failed run.
Earlier [control failures](../compat/results/arm-controls-20270101.json)
include both missing and late echoes. In the new
[interactive test](../compat/m4/README.md) the host sends Ctrl-C to
the foreground shell loop, then waits for the tty to echo it before
letting the interrupt trap finish. The shell has to report status 130.
The 500 immediate interrupts still run separately on each kernel.

The [repeated comparisons](../compat/results/README.md#existing-workloads-after-the-thread-changes)
with the shared VM kernel at `5858c7a` passed 45 Arm and 32 x86-64 checks.
Both matched all 258 interactive bytes. Twelve more Arm SMP boots, 32
x86-64 context boots and 776 x86-64 ext4 boots passed independent review.
The [separate immediate interrupt run](../compat/results/x86_64-immediate-ec9a39f.json)
failed one of the 500 Linux iterations. That stress result is excluded
from both standard counts.

With no user stack override, the clean Arm integration run at `4e9ad80`
passed all 27 checks in `scripts/linux_check.py --smp`, including the
eight Linux and eight Keruba BusyBox boots and six dedicated SMP boots. At `e724129`
the clean verification runner passed 29 linked suites with 877 Verus
checks across all configurations. The separate authority and planner
suites passed as well. Counts include repeated profiles. They are
distinct from the [claim inventory](#proof-status).

The [complete verification command](verification.md#running-the-proof-and-host-checks)
also passed the standalone authority, planner and tooling checks on the
following revisions. Each linked suite can run several profiles.

| Kernel | Linked suites | Verified items | Rejected mutations | Hosted tests passed |
| --- | ---: | ---: | ---: | ---: |
| [`71023b0`](../verification/results/71023b0.json) | 30 | 899 | 322 | 460 |
| [`6b25df4`](../verification/results/6b25df4.json) | 30 | 965 | 396 | 477 |
| [`a62c714`](../verification/results/a62c714.json) | 31 | 1,038 | 463 | 524 |
| [`e740d5b`](../verification/results/e740d5b.json) | 33 | 1,152 | 623 | 694 |
| [`9e1ddfb`](../verification/results/9e1ddfb.json) | 33 | 1,160 | 645 | 715 |
| [`e025172`](../verification/results/e025172.json) | 33 | 1,164 | 679 | 719 |
| [`51754dc`](../verification/results/51754dc.json) | 33 | 1,200 | 777 | 742 |
| [`6760b70`](../verification/results/6760b70.json) | 33 | 1,200 | 777 | 744 |
| [`d05b126`](../verification/results/d05b126.json) | 33 | 1,242 | 843 | 751 |
| [`2ed9379`](../verification/results/2ed9379.json) | 33 | 1,242 | 843 | 762 |
| [`1007908`](../verification/results/1007908.json) | 33 | 1,248 | 889 | 768 |
| [`e106a85`](../verification/results/e106a85.json) | 33 | 1,248 | 889 | 773 |
| [`4b8342e`](../verification/results/4b8342e.json) | 34 | 1,274 | 923 | 784 |
| [`e849168`](../verification/results/e849168.json) | 34 | 1,290 | 943 | 791 |
| [`dd8b091`](../verification/results/dd8b091.json) | 34 | 1,297 | 973 | 801 |
| [`c5cb096`](../verification/results/c5cb096.json) | 34 | 1,321 | 1,031 | 813 |
| [`48ce6e6`](../verification/results/48ce6e6.json) | 35 | 1,381 | 1,089 | 834 |
| [`e7c85ad`](../verification/results/e7c85ad.json) | 35 | 1,392 | 1,114 | 842 |
| [`845e1d8`](../verification/results/845e1d8.json) | 35 | 1,405 | 1,134 | 846 |
| [`4860947`](../verification/results/4860947.json) | 36 | 1,427 | 1,199 | 870 |
| [`bee1222`](../verification/results/bee1222.json) | 36 | 1,491 | 1,347 | 887 |
| [`b216ca6`](../verification/results/b216ca6.json) | 36 | 1,507 | 1,375 | 892 |
| [`4f701da`](../verification/results/4f701da.json) | 37 | 1,794 | 1,387 | 946 |
| [`3f38da8`](../verification/results/3f38da8.json) | 37 | 1,794 | 1,387 | 946 |
| [`d2cdfb4`](../verification/results/d2cdfb4.json) | 37 | 1,794 | 1,389 | 946 |
| [`e98c618`](../verification/results/e98c618.json) | 38 | 1,802 | 1,399 | 951 |

At `0b05d02` the full run stopped at a boot geometry host test. An
early image-size check in the small kernel returned `Image` before
`Ram` when both inputs were invalid. The incomplete log has SHA-256
`77d31fae173f16e3039327c2d5487df2142b599c0d87c4883d88574d285ae96f`.
The [geometry proof](../verification/geometry/README.md) now covers the
small-image bound in the common admission function. Its focused run
passed 27 Verus checks and 77 hosted tests across four builds. All 13
altered implementations failed a contract. In the expanded Server test,
the page before the final RAM page belongs to the text store. The test
checks that an archive can end at RAM end with a separate DTB, and that
the loader rejects a DTB in that text page.

The earlier count of 302 at `71023b0` omitted 14 copy mutations and
six leaf mutations. Both suites used different log wording. These
totals include both. The second run includes the requeue proof.

One later run at `a1fd183` completed all 30 linked suites and the
authority proof and host tests. The shell stopped during the external
construction checks. Rust gave the expected `E0451` on
`construct_instance.rs`, but `grep -q` closed a pipeline early and the
writer reported a broken pipe. The summary rejected this incomplete
run. Its log has SHA-256
`b100ac85ffaf05d454a905d03847db261a9946c4180693fb816d549c959427c7`.
The [runner](../scripts/authority-verify.sh) now reads the complete
diagnostic from a file and checks the error at the start of a line.
The saved diagnostic and a longer version passed the new check. The
wrong error and a successful compile both failed it.

A second checkout at `b0f351d` predates that runner fix. Its 31 linked
suites finished. The old script reported a broken pipe on the expected
`E0603` in `host_issuer_private.rs` and the summary rejected the run.
That incomplete log has SHA-256
`673454a8af7d15978ccc21758be11616809e4e26211628ec1b31a5b89659b553`.

## Arm console reproducibility

Two fresh multithreaded TCG series at `308d00b` found Linux control
failures before the comparison could finish. Three boots in the first
series included unsolicited hrtimer lines. Two more had absent or late
Ctrl-C echo. In the repeat one boot each at three and four CPUs printed
the newline before the echo. No such output was accepted or filtered.

With [only the Arm interactive child pinned to CPU 0](../compat/m4/README.md),
six fresh Linux boots and two paired Keruba boots at **each** of three
and four CPUs matched the original expected bytes. The only changed
archive member was `/init`. The control does not constrain the other
tests or establish an IRQ routing guarantee. Unsolicited kernel lines
can still fail a strict comparison.

The next run at `ca2ee8d` stopped on Linux boot 2 at four CPUs.
A complete Linux timer notice appeared between the shebang case header
and its stdout frame. The log had SHA-256
`99b1ea276b56e2b3d8ff3a7c763e19ee2d99519318084480c95d6104d466deed`.
With the [new notice rule](../compat/m4/README.md), replay identified
line 330 and matched all 21 cases and the interactive bytes against
boot 1. That replay leaves the original failed run and its skipped
Keruba pair out of the pass count.

The subsequent [Arm and x86-64 comparisons](../compat/results/README.md#existing-workloads-after-the-thread-changes)
at `f0e96a6` passed fresh execution and review. All 21 BusyBox cases,
the interactive exchange and the SSH streams still match the original
reports. The x86-64 run also preserved the outcomes of all 39 ext4
suites at one, two, three and four CPUs.

## Keeping the selected guest build

An x86-64 run intended for `43a679c` started with a copy made before
the new build finished. The launch record identifies the
[earlier requeue image](../compat/results/thread-requeue-20261231/requeue.json)
from `2d9c8b9`. Five procfs cases reported absent paths, and the run
stopped. Its one-CPU procfs console has SHA-256
`8bd94b879f411e0aa0beb3b9a1e3cfdf75bccc0d16ec6ab29b8e7143ee74d317`.
The entire attempt is excluded from the membership comparison.

A clean rebuild produced the intended x86-64 image with SHA-256
`9406d16f213ff2386df3404871e154d4fca357d71b260e5268bb85823c15c9cb`.
The [thread runner](../compat/threads/README.md#run-the-thread-gate)
can now check a build-host digest before launching QEMU. Supplying the
older Arm build with the new digest rejected the run before it created
a capture directory.

## Host filesystem tools during the Arm comparisons

While reviewing the four-CPU Arm Python workload at `5e3a5b3`, Docker
reported an I/O error opening the pinned Debian image. The guest had
shut down. The checker stopped with exit 125 before starting e2fsck.
The run log has SHA-256
`8abee8f656b10267ac49ccde45c454b1141d31e5f028a08deb47c2cee010b76c`.
A separate check with [native e2fsck](../compat/ubuntu/cloud.md#try-the-console)
1.47.4 passed all five stages on the four saved Python disks. The disk
hashes stayed unchanged. The interrupted comparison remains incomplete.

The same Docker outage blocked six SSH checks in a separate Arm run
at `d6b2b82`. The helper container could not start. A restart of the
idle Docker engine restored access to both pinned images. The
Ubuntu test rerun completed with 91 passes and two skips. It also
reported a Python resource warning in a host test. Closing that test's
SQLite connection explicitly removed the warning in all six service
tests.

A fresh Arm comparison after the restart passed SSH and SMP. Two
[one-CPU Linux controls](../compat/results/arm-controls-20270101.json)
failed. Ctrl-C appeared after a newline at transcript byte 87 in
BusyBox boot 1. An interrupt timing notice split the console exchange
at serial byte 18,692 in metadata boot 2. The first failure blocked
the paired comparison. The runner now identifies the guest and reports
the first differing byte. Both saved errors still fail on replay.

## Scheduled maintenance during the service workload

A [four-CPU Arm guest](../compat/results/thread-maintenance-20270101.json)
at `ca2ee8d` passed all five service starts, then failed the final system
state check. The scheduled firmware refresh failed at the systemd keyring
step while changing group. That operation is still unsupported. The
[offline thread comparison](../compat/ubuntu/service.md#offline-thread-comparisons)
now disables that timer equally on Linux and Keruba. A four-CPU x86-64
run at `d6b2b82` passed the service, reboot and independent review checks
with this setting. The standalone comparison still uses the usual timers.

## Native glibc threads

**31 December 2026 UTC.** At `cdfbd2d`, all 13 cases of the
[native pthread probe](../compat/threads/README.md) passed on Keruba
with Ubuntu Base on AArch64 and x86-64, each at one and four vCPUs.
The cases cover thread identity and isolated TLS, shared descriptors,
mutex and condition waits, a condition timeout, directed signal
delivery, joins, repeated thread lifetimes, and fork, exec and group
exit from a worker. They also check that a worker can join an exited
leader and retain the process PID until the last thread exits.

In this comparison, threads sharing an address space took turns and
could use any CPU allowed by their affinity. Independent processes
could already run in parallel. [Later Server builds](smp.md#paired-user-entry)
also run pairs of sibling threads together. CPU 0 still owns kernel
services. These runs cover the native C probe. The earlier BusyBox archive, distribution comparisons and
scheduling proofs have their own scopes.

Later [glibc comparisons](../compat/threads/README.md) cover 65 cases
across ten suites, including cancellation, owner death, worker exec,
thread-directed signals, requeue, two aliases of the same memfd
and [per-thread I/O priorities](../compat/thread-ioprio/README.md).
[Per-thread proc entries](../compat/thread-proc/README.md) expose task
IDs, names and descriptors. The probe watches detached workers appear
and disappear and checks that each runs its TLS destructor once.
[CPU clocks](../compat/thread-cpu/README.md) worked for the caller
before this comparison. At `665d0d2` a CPU-bound sibling was preempted,
but all four cases using clock IDs that encode the target failed.
At `f0e96a6` all five passed on each ABI at one and four CPUs.
[Alpine's six musl cases](../compat/alpine/threads/README.md) include
a condition broadcast that first timed out at `09fd064`. All six passed
after adding `FUTEX_REQUEUE` at `b23135c`. These are separate kernel
revisions, each with retained Linux controls.

## Stack size and process limits

At `5e3a5b3` the [six glibc limit cases](../compat/thread-limits/README.md)
all failed on x86-64. The first change at `0740458` let processes query
`RLIMIT_DATA` and share a mutable `RLIMIT_STACK` across threads. The
four-CPU reruns on both ABIs passed the first four cases and failed
the last two with `ESRCH`. At `7ca4d76` the live descriptor table and
the retired process expose the correct file limit until reaping.
All six cases passed on Linux and Keruba on each ABI at one and four
CPUs. The hosted tests also cover a failed exec with oversized arguments
and immediate reuse of a retired descriptor slot.

The [stack proof](../verification/exec-stack/README.md) checks whether
the process may apply the new limit, exactly which initial images fit
and which bytes to copy into the new mapping. It covers both the case
where the mapping is shorter than the scratch buffer and the case
where it needs extra zeroed pages. Verus verified 19 items and rejected
15 altered implementations. Seven hosted tests passed on each ABI.

The [combined x86-64 run](../compat/results/thread-gate-d6b2b82/x86_64.json)
at `d6b2b82` included the six limit cases. All 76 boots passed a second
review. At `0b05d02`, both ABIs passed the six limit cases at one and
four CPUs again. A separate replay checked all eight launches, kernel
and disk hashes, consoles and shutdowns. The 16 small-kernel musl
boots at the same revision also passed execution and replay.

## Checking repeated thread creation before shutdown

The [live pool comparison](../compat/results/README.md#thread-resource-use)
ran the same program with zero, one and 32 batches. All ten pool counts
returned to their control levels on both architectures. The two private
pages acquired after entry were already present in the empty run. Both
architectures also saw one `ENOMEM` at startup. An Arm diagnostic run
traced a 4 KiB `PROT_NONE` request with flags `0x32` at the start of
the allocated heap. The kernel rejected fixed mappings below the ordinary
mapping arena.

The [heap change](linux-initramfs.md) permits private anonymous replacement
within the current heap. At `cba3a93` the full 36-boot comparison and
raw capture review passed on both ABIs. Every diagnostic boot reported
zero resource-limit errors. They still ended with 303 private frames
on Arm and 304 on x86-64. The earlier result remains in the archive.
The separate process-shared musl tests passed another 16 boots at the
same revision, including requeue and cross-process condition waits.

The [heap range proof](../verification/heap/README.md) established
the exact page interval from the request and the live break. Verus
accepted six checks and rejected all 17 alterations. The two range
tests and four syscall tests passed on each ABI.

## Sharing an anonymous page through fork

The [small-root musl test](../compat/shared-anon/README.md) runs as
PID 1 on the default kernel. An initial 16-boot series passed on both
architectures. In a second series the app also counted its allowed CPUs.
All 16 [saved boots](../compat/results/shared-anon-20270101/manifest.json)
passed, including requeue and a process-shared condition wait. The
[hosted tests](../kernel/linux/src/process/tests/anonymous.rs) separately
cover removing a waiter at exit, refilling the whole bank and using a
recycled task slot with a fresh backing identity.

## Thread IDs on exit and exec

At `48db0b5`, a child using its own address space cleared a shared
marker that Linux left intact. A worker whose thread ID was on a
read-only shared page preserved the word, but a waiter timed out.
[All four earlier runs](../compat/results/thread-tid-20270101/initial.json)
show both differences. Each guest also passed the three control cases.

At `e740d5b`, the [five exit checks](../compat/thread-tid/README.md)
matched Linux at one and four CPUs on Arm and x86-64. The kernel now
counts owners of the departing thread's VM after sibling cleanup and
before waking a `vfork` parent. It can wake one waiter on a readable
shared word even when the write fails. The [hosted tests](../kernel/linux/src/process/tests/anonymous.rs)
also check a private waiter, a second shared waiter, leader exit before
worker exit, and a `vfork` child on either exit or exec.

## File limits after a descriptor-table split

Two new [hosted tests](../kernel/linux/src/process/tests/limits.rs)
failed at `4ff867b`. A worker changed its soft limit from 64 to zero and
the leader still saw 64. Releasing the first independent table also
recorded an exit-only limit while live process members remained.
The limit now stays on the process through reaping. Every descriptor
allocation takes the caller's process limit explicitly, even on receipt
of a file over a Unix socket. Fork copies the value and a later change
in the parent leaves the child alone. A single table can serve callers
with different limits. Lowering a limit still lets a thread use or
close a descriptor above it.

The [descriptor tests](../kernel/linux/src/process/tests/files.rs)
also call the native dispatchers on both architectures. A thread
created without `CLONE_FILES` gets a private copy through either
`clone` or `clone3`. A worker can split its table later with
`unshare(CLONE_FILES)`. Its next pthread shares that table. Both
paths reserve the new slot and check the reference increments before
publishing a copy. A full pool leaves owner counts and TID outputs
unchanged. Other forms of `unshare` remain unsupported except for
the no-op `unshare(0)`.

## A waitable child sharing a file table

At `761deca`, legacy `clone(CLONE_FILES | SIGCHLD)` accepts a shared
descriptor table independently of `CLONE_VM`. A private copy takes its
open-file references before the parent receives a pidfd. A shared table
sees the new descriptor. A failed pidfd allocation neither parks a
`vfork` parent nor publishes a child. A separate process that still shares
the table forces a split before `exec` closes marked descriptors. The
[dispatch tests](../kernel/linux/src/process/tests/shared_files.rs)
exercise both ABIs, including worker exec and a full table pool.

Classic [record locks](../kernel/linux/src/fd/record_lock.rs) now use
the table slot and generation for ownership. The holder PID reported
by `F_GETLK` is a separate field. The [paired results](../compat/results/README.md#threads-on-ubuntu)
retain all 48 earlier failures and 48 successful Keruba observations.
A `vfork` child cannot start a new thread before replacing its image.

## Waitable clone3 children

The [ABI decoder](../kernel/linux/src/process/clone.rs) accepts the
original 64-byte request and zero-extended layouts, then routes
`SIGCHLD` children through the same process code as legacy `clone`.
A private VM snapshot precedes parent PID and pidfd writes. The
kernel switches back to the parent's root immediately after writing
a private child TID. The [hosted tests](../kernel/linux/src/process/tests/clone3.rs)
check both address spaces before another scheduler pass. They also
cover descriptor exhaustion, argument rejection, signal inheritance
and the six combinations of VM sharing, parent suspension and file
table sharing.

## A waitable child in a shared address space

Legacy `clone(CLONE_VM | SIGCHLD)` now copies the process and descriptor
table while retaining the VM. The parent stays runnable. Both the child
and a new thread inherit the signal mask with an empty pending set and
a disabled alternate signal stack. A `vfork` child keeps the old stack
registration while the parent is suspended.

[Hosted syscall tests](../kernel/linux/src/process/tests/shared_vm.rs)
exercise a private futex shared across two process IDs, independent
wait status, signal stacks and a worker replacing the child process
with `exec` while its parent keeps the old VM. The
[worker tests](../kernel/linux/src/scheduler/worker_tests.rs)
check that both process IDs take turns on their common root and the
last process regains independent scheduling. A second test replaces
the parent and then, in a separate run, the child. Only the unchanged
process can use its saved choice. Both roots can go out to workers
before either comes back. The test checks their registers, reaps
the child exactly once and checks the final resource counts.
Both ABI configurations passed. Cross-process sharing of signal
dispositions and file tables is outside this change.

At `5858c7a` [six guest cases](../compat/thread-vm/README.md)
matched Linux at one and four CPUs on each architecture. The
[first attempt](../compat/results/thread-vm-first-20270101/README.md)
had a Linux timeout in case 03 on four x86-64 CPUs. A separate trial
moved a print out of the interval between observing the child ID and
waiting. It completed 500 iterations without a timeout. The revised
case keeps the actual requeue, wake, cleared word and exit status
checks. The reason for the original timeout remains open.

## Robust mutexes on exit and exec

At `e025172` all six [native list tests](../compat/thread-robust/README.md)
matched Linux on both architectures at one and four CPUs. A child registered
a list with the lock either before or after its link. The parent checked that
its own lock was untouched, that a waiter bit survived owner death and that
the pending operation ran even after 2,048 list entries. A pipe kept the
replacement program alive while its parent checked the old lock after
`exec`. The [eight captures](../compat/results/thread-robust-20270101/robust.json)
include ten observations per boot. Thread gate version 11 adds the suite.

## Waking a private waiter after a protection change

Linux can wake a private futex without reading its word. At `e025172`
Keruba tried to read the word first and returned `EFAULT` on a temporarily
protected page. Every [original guest](../compat/results/thread-wake-20270101/initial.json)
failed the same three cases. At `91cf068` the kernel checks alignment
and address range, then wakes by VM identity and virtual address.
A private wait still compares the word. Non-private wakes still require
a readable mapping. Both ABIs matched all [six cases](../compat/thread-wake/README.md)
at one and four CPUs, including masks and requeue. Version 12 of the
thread gate adds these cases and checks new Python console warnings.

## Failed exec and interrupted waiters

At `51754dc` the five [failed exec cases](../compat/thread-failed/README.md)
matched Linux. In [two signal cases](../compat/thread-interrupt/README.md)
the same build incorrectly restarted a futex wait with an absolute
deadline. A store to the original word made the restart visible as
`EAGAIN` after the handler ran. Linux returned `EINTR`. At `6760b70`
cancellation checks the saved deadline directly. All seven signal cases
matched on both architectures at one and four CPUs, including resuming
an untimed wait with its original mask. Version 13 of the thread gate
adds both suites.

## Checking the futex timeout first

At `5bdd9ab`, a wait with a malformed timeout and an unreadable word
returned `EFAULT`. An unreadable timeout and an unaligned word returned
`EINVAL`. Linux returned the opposite error in both cases. All
[four earlier boots](../compat/results/thread-arguments-20270101/initial.json)
showed the same failures. At `9facf89`, Keruba copies a wait's optional
timespec before checking the key or mask. A retry uses the saved deadline.
Wakes ignore that argument and requeues still treat it as a count.
The [six cases](../compat/thread-arguments/README.md) matched Linux on
both architectures at one and four CPUs. Version 14 of the thread gate
adds the argument checks.

## Scheduling policy and process timers

At `10aebf8` the [policy checks](../compat/thread-policy/README.md)
passed on both architectures at one and four CPUs. glibc can create
a thread with explicit `SCHED_OTHER` policy and query a sibling after
a nice change. Other scheduling classes remain unsupported.

At `3f5626e` the [CPU timer cases](../compat/thread-itimer/README.md)
also passed on all eight Linux and Keruba boots. A thread armed
`ITIMER_VIRTUAL` or `ITIMER_PROF`, waited through an idle interval and
let another thread consume the budget. The process received one-shot
and periodic signals. Each thread could disarm the other's timer.
Fork left both timers off in the child. The first four Keruba boots
at `10aebf8` failed at the initial timer calls and remain in the record.

The twelve hosted configurations at `3f5626e` passed 5,343 tests.
In the paired scheduler test, a 100 ns slice and a 150 ns slice
together used the remaining 200 ns of the budget. Both threads saw the expired timer and one
shared signal. These are hosted samples. A guest timer can run late
until the dispatcher accounts for an interval. The tests leave
hardware clock accuracy and time accounting outside the proof claims.

The [timer arithmetic proof](../verification/cpu-timers/README.md)
covers the initial 4 ms tick, reading the remaining time, disarming and
one-period advancement without wraparound. Verus checked six items
and rejected all 15 altered implementations. The timer tests ran on
both hosted ABIs. The proof uses the sampled CPU charge as an input.

## Sibling page permissions

In the [permission tests](../compat/thread-fault/README.md), a worker
accesses a page after its sibling changes the permissions. Arm reported
a missing page on both accesses. At `af60b41` it reports a permission
fault, matching x86-64 and Linux in
[all eight boots](../compat/results/thread-fault-20270101/fault.json).
The leader restored the permissions and read the original byte.
The hosted scheduler also checks the case where one sibling wants to
unmap the page as the other reports a fault. Classifying the fault first
preserves the reason and address. The twelve hosted configurations
passed 5,345 tests. The 120 disk tests skipped in this run require
separate fixtures.

## Selecting a thread for user entry

A turn now records the winning thread, group, logical VM, execution
principal and translation root. After signal delivery the scheduler
rechecks that choice, handles any retry and reads the current free mask
before user entry. The reservation check runs before either value leaves
its slot. [Hosted tests](../kernel/linux/src/scheduler/worker_tests.rs)
exercise these decisions on both ABIs. A caught signal interrupted a pipe
read while the only permitted CPU was busy. The handler entered the
software worker mailbox only after that CPU returned. Stop and group exit
both cancelled the turn. A separate exec test kept the principal and VM
key while invalidating the old translation binding.

## Returning a thread from a worker CPU

At `d6b2b82` the two hosted ABI configurations across six profiles passed
4,693 checks with 120 existing ignores. Clippy passed all twelve with
warnings treated as errors. These counts include repeated configurations.

The [scheduler tests](../kernel/linux/src/scheduler/worker_tests.rs) use
the RAM syscall fixture and software worker mailboxes. Two siblings
borrow the same root on three workers while retaining their own TLS.
Independent processes return out of order. Over three fork and reap
cycles, each child uses the same CPU, task slot and VM slot with a
fresh identity. The test checks an old return is refused. Shutdown collects
outstanding workers and refuses to release a live task's keys early.
[Separate tests](../kernel/linux/src/recipient.rs) exercise every identity
field and both occupied destinations without needing a guest.

The [CPU affinity workload](../compat/thread-affinity/README.md)
found a case where both CPUs reported timer activity but a pair of
pinned siblings made no progress. The [two x86-64 failures](../compat/results/thread-stall-20270101/manifest.json)
ended with status 142 despite clean guest shutdown. Both Linux controls
and Keruba on Arm passed the full six-case workload at one and four CPUs.
Stopping the local APIC countdown during a synchronous worker wait
let the same x86-64 case finish all eight handoffs. The test kernel
then passed five full four-CPU repetitions. The production change
is confined to x86-64. The [fresh captures](../compat/results/thread-affinity-20270101/affinity.json)
at `5e3a5b3` passed on both architectures at one and four CPUs, with
all six cases matched against Linux and all eight boots reviewed.

## Running two siblings at once

On 1 January 2027 the [paired reservation](../verification/handoff/README.md#withdrawing-two-attachments)
at `9a3cb73` gained a second receipt for CPU 0. The worker retains
the sole right to edit the root. Even an exact worker reply cannot
release it before CPU 0 has withdrawn its own translation and returned
its ticket. A worker may finish before the dispatcher. The sequence
also handles the reverse order. Higher-level code must still ensure
the receipts correspond to real hardware withdrawals.

At `dd8b091` a separate build used that reservation to run two sibling
threads on CPU 0 and one worker. Both return before kernel services
resume. CPU 0 remains the only dispatcher. The
[first 24 boots](../compat/thread-pair/README.md#first-observations)
compared Linux 6.12.121, serialized Keruba at `e849168` and the paired
image. Pinned arithmetic, inherited affinity and disjoint mapping
changes passed on one through four CPUs on AArch64 TCG and x86-64 KVM.

A [second 24 boots](../compat/thread-phase/README.md#what-we-measured)
compared a two-stripe image filter with a scalar calculation. Each
worker recorded its start and end time. At two, three and four CPUs,
one measured entry on each CPU overlapped **inside both work windows**
for about 2 ms. The one-CPU runs recorded no pairs. These are guest
intervals. No speedup or physical CPU throughput follows from them.

After changes to the Server dispatcher, `4860947` passed the ordinary
[Arm](../compat/results/thread-regression-4860947/arm64.json) and
[x86-64](../compat/results/thread-regression-4860947/x86_64.json)
comparisons. In the [x86-64 storage checks](../compat/results/thread-regression-4860947/x86_64-ext4.json)
all 39 suites kept their expected effects on one through four CPUs.
The separate Ubuntu Server thread gate checks the paired path.

The [placement proof](../verification/selection/README.md#choosing-a-sibling)
at `85dbf31` checks the second round-robin choice, the CPU left for it
and the exact identity check after servicing the other trap. With 16
and 32 slots Verus checked 44 obligations per run. All 46 changes to
private copies per run failed verification. The [hosted scheduler tests](../kernel/linux/src/scheduler/worker_tests.rs)
at `9cf553a` check nonzero CPU accounting in both trap orders, including
exit and exec, delivery to an unmasked sibling and the weighted
scheduler's separate path. All 26 scheduler tests passed on each ABI.

## Linux Test Project

**31 December 2026 UTC.** We ran [82 commands](../compat/ltp/README.md)
on Linux 6.12.121 and Keruba for both architectures. The first
Keruba kernel was `2ada175`. We saved [all 328 VM consoles](../compat/results/ltp-20260930/first/)
in `e8ee438` before changing the kernel in response to LTP.
Adding `/proc/meminfo` at `708e4f1` moved 68 commands on each
architecture from broken setup to a pass. Seven more each passed with
the [subsequent changes](../compat/results/ltp-20260930/README.md#after-the-syscall-changes)
through `df7defa`. That leaves 81 passes and one configuration skip
on Arm and 82 passes on x86-64, matching Linux.

We rebuilt both guest images and repeated the full profile on both
kernels. The input hashes matched. In the [comparison table](../compat/results/ltp-20260930/history.csv),
each row follows one command from its first attempt to its repeat.
Every eligible command matched Linux on both final runs, down to
the sequence of individual pass messages by source line or subtest
number. The [comparison script](../compat/ltp/history.py) also
checks new captures against the same Linux reference.
The [threaded kernel run](../compat/results/ltp-20260930/README.md#threaded-kernel-regression)
at `09fd064` and the [membership run](../compat/results/ltp-20260930/README.md#thread-membership-regression)
at `43a679c` matched again with 328 new Linux and Keruba boots each.
The [Server comparison](../compat/results/ltp-20260930/README.md#paired-server-revision)
at `4860947` and the [typed futex run](../compat/results/ltp-20260930/README.md#typed-futex-regression)
at `bee1222` also matched all 163 comparable results with the original
one-CPU settings. The [interrupted call comparison](../compat/results/ltp-20260930/README.md#interrupted-calls-regression)
at `b216ca6` matched the previous table byte for byte in 328 fresh
boots. The first run stays unchanged.

We repeated the original test with [rebuilt pre-fix kernels](../compat/results/ltp-20260930/README.md#rebuilding-the-first-kernels).
The first and rebuilt tables are byte-identical. This adds 164
Keruba boots to the 984 attempts in the four measurements. All
1,148 distinct attempts remain available for offline review.

These LTP tests exercise a subset of the Linux ABI, including anonymous
pages shared across fork. The later native pthread runs above exercise
threads sharing an entire address space.

We then ran the [same Python program](../compat/ubuntu/abi_guest.py)
inside Ubuntu Server on both kernels, both architectures and both CPU
counts. [All eight boots](../compat/results/ubuntu-syscalls-2026-12-31.json)
passed, including the data checks across a fork, short packet reads,
offset handling and clean disk shutdown. These checks stand apart
from the 82 LTP commands. The Server host suites passed 445 tests
in the Arm configuration and 454 in the x86-64 configuration,
including 15 disk fixture tests in each. The smaller disk builds
passed another 12 Alpine package-exchange boots on each architecture.
All 24 filesystems passed their offline checks.

## What Linux programs see

**31 December 2026 UTC.** Both architectures now report `Linux` as the
system name and `6.12.121-keruba` as the release. The suffix identifies
Keruba to programs that also run on the pinned Linux 6.12.121 reference.
The version field still reads `Keruba Linux personality`. `/proc/version`
uses the same values. All RAM and disk profiles expose each field
separately under `/proc/sys/kernel`. The release describes the ABI
target. It makes no promise that every Linux system call exists.

The [Arm serial console](images/alpine-aarch64.png) and
[local SSH session](images/alpine-aarch64-ssh.png) show this identity
in Alpine's own `uname -a`. On an x86-64 KVM host, BusyBox printed
`Linux 6.12.121-keruba Keruba Linux personality x86_64` during the
one- through four-CPU [terminal tests](../compat/x86_64/check_smoke.py).
The older recorded results retain the identity of the tested kernels.

## Ubuntu on AArch64

**31 December 2026 UTC.** Ubuntu Server 26.04.1 LTS boots on Keruba
with one or four CPUs and 512 MiB of RAM. In the
[live console](images/ubuntu-server-aarch64.png), Ubuntu's systemd
259.9 is PID 1, `systemctl is-system-running --wait` reports `running`,
and Python 3.14.4 recognizes Linux. The local target starts Bash after
basic services and journald. It skips cloud-init, network readiness,
gettys and SSH. This test covers neither the installer nor a multi-user
login. [Build the full disk and try it](../compat/ubuntu/cloud.md).

Three images and a reboot test exercise different parts of the kernel.

- [Ubuntu Base](../compat/ubuntu/README.md) checks glibc 2.43, Bash,
  job control and installing a local package with `dpkg`. The next boot
  checks the files left on ext4 and the fresh `/run`.
- [The smaller Server image](../compat/ubuntu/server.md) boots systemd
  and runs a service. Linux then reads the service message from the
  journal on a read-only copy of the disk.
- [The full Server image](../compat/ubuntu/cloud.md#what-changes-for-this-vm)
  uses Ubuntu's cloud root and package database on a 2 GiB ext4 disk.
  `dpkg-query` counts 614 installed packages. Only a subset ran.
  The [paired check](../compat/ubuntu/cloud_check.py) runs the same
  commands on the pinned Linux reference and Keruba at each CPU count.
  Python selected descriptor 255, mapped the 33,163,072-byte ICU data
  library and compared its last page with `pread`. Each guest shut down
  through systemd and passed all five filesystem checks. Linux then
  [verified each saved journal](../compat/results/README.md#ubuntu-server-on-aarch64)
  on a read-only copy of the corresponding shutdown disk.
- In the [reboot comparison](../compat/results/README.md#rebooting-the-same-ubuntu-installation),
  Linux and Keruba each booted a copy of the other's disk at both CPU
  counts. Each guest read the first boot's journal entry and ran a new
  [Python service](../compat/ubuntu/cloud.md#run-a-python-service).
  A separate read-only Linux guest verified the active and archived
  journals by boot ID. The service's recorded release always matched the
  kernel running the second boot. Each time, `dpkg` returned `arm64`
  and Python selected `linux-aarch64` with the same native extension
  suffix. Linux verified four active and three rotated journals after
  the second boots. All eight shutdown disks passed `e2fsck` and
  independent review.

The Arm Server profile has 32 task slots. A read-only cache lets
processes share identical executable pages. Ubuntu exposed a problem
when systemd reloaded unit files. The dynamic loader maps a whole
library, then replaces the writable part. If a later process found
room for only part of the library in the cache, Keruba made a private
copy of the entire mapping. With 29 tasks live, a 6,378,672-byte `mmap`
returned `ENOMEM` in two generators. Both exited with status 127, yet
`systemctl daemon-reload` reported success.

At `0839481` the loader [keeps shared pages](linux-initramfs.md#process-and-abi-boundary)
at the start of that mapping. In a one-CPU diagnostic run, the SysV and
verity generators needed 98 and 96 private frames for it during reload.
Both exited successfully. The VM still has 512 MiB of RAM. The tests
cover replacing a reservation, preserving the old data on allocation
failure, and the final cleanup after fork.

On a separate one-CPU boot at `16a3ae6`, three successive reloads each
started the Python service. Its three journal messages identified
`6.12.121-keruba`. Systemd reported zero failed units, and the disk
passed `e2fsck` after shutdown. No generator failure appeared in that
run or in the four cross-kernel reboots. The Ubuntu test suite,
including offline image rebuilds and journal review, passed all 58
tests with the pinned images available.

The separate shared file cache can grow from 16 to 46 MiB when boot
data leaves the optional bank free. The [proof](../verification/shared-cache/README.md)
covers the geometry. Running Python and journald still relies on tests.

A reboot from a Linux-written disk exercised features absent on the
pristine image. Linux creates a journal with an inherited file access
ACL. [Keruba preserves it](../compat/ext4/XATTR.md) when writing file
data. During journal rotation, two files can each have an 8 MiB mapping
while other writable mappings remain open. Keruba now limits
[writeback reservations](linux-storage.md#shared-file-mappings)
to 16 MiB per file, matching the unit of writeback. Keruba preserves
ACLs on disk without enforcing them. All processes run as root in a
private VM. These Server results preceded shared-address-space threading.
Netlink and several cgroup features remain open.

At `488791b` the Server and smaller Ubuntu configurations passed 432
and 407 hosted tests respectively. Each count includes 15 extra
filesystem tests with real ext4 images. These exercised Linux-created
journal and orphan records, interrupted writeback, checksums and file
updates. The input hashes were unchanged. All four output images from
the volume and VFS write tests passed `e2fsck`. The Server build with
the loader change passed 435 hosted tests, including the 15 filesystem
tests. Both new disk outputs passed `e2fsck`. The 14 input hashes
matched after the tests.

## Alpine on AArch64

**31 December 2026 UTC.** [Alpine 3.25.1](../compat/alpine/README.md)
boots directly from a writable, journaled ext4 root. The console now prints
`OpenRC 0.64.3 is starting up Linux 6.12.121-keruba (aarch64)`. Alpine's BusyBox
runs as PID 1. OpenRC mounts `/proc` and `/run`, sets the hostname and
starts `local`. Exiting the login shell runs the shutdown services, syncs
the guest, remounts the root read-only and powers off.

The [paired results](../compat/results/README.md#alpine-on-aarch64)
at `b653206` cover the following AArch64 configurations.

- **Writable root.** Two six-boot sequences at one and four CPUs used the
  same initial image. Keruba installed `ed`, `jq`, `oniguruma` and `tree`.
  Linux used and removed them. Then the roles reversed. Each guest
  checked both the package database and the programs. Every shutdown
  left a clean filesystem. The [serial capture](images/alpine-aarch64.png)
  shows the kernel banner, `uname -a` and the default runlevel.
- **Program loading.** Eight further boots ran a musl PIE and a
  freestanding mapper on both kernels, each at one and four CPUs.
  The PIE called linked and dynamically loaded code and exited with
  status 73. The mapper checked executable pages, fixed replacement,
  partial-page zero fill and the exact `SIGBUS` observation beyond EOF.
  A terminal drain before exit prevents Linux's PID 1 diagnostic from
  interrupting the last line of the freestanding test.

Three more boots exercised the [serial launcher](../README.md#boot-alpine-linux-on-aarch64)
on private copies. A two-CPU boot installed the packages and wrote files
to `/root` and `/run`. A three-CPU boot of that disk found the file in
`/root`, a fresh `/run` and a working `jq`. A four-CPU boot repeated the
screenshot commands on a fresh disk made with the final recipe. All
three boots passed `e2fsck -fn`. The original image stayed byte-identical.

OpenRC also started Dropbear on temporary disks under both kernels at
one and four CPUs. Each [local SSH console](../compat/alpine/README.md#local-ssh-console)
returned exit 37 from one connection, then read back the same file
through `/dev/pts/0` on a second connection. The [four-CPU session](images/alpine-aarch64-ssh.png)
shows a separate interactive install. These checks use a trusted root
account, signed local packages and a restricted loopback forward. They
ran before shared-address-space threading and used only local packages.
The x86-64 results below still apply to static programs.

### AArch64 regression checks after Alpine

The network-only run passed 29 checks and the combined network and SMP
run passed 42. Both passed independent review. Two earlier attempts at
the combined run failed when Linux placed the Ctrl-C echo after the
newline on two, three or four CPUs. The comparison still checks the
exact transcript. The retained runs are `check-alpine-20261231-01`
through `-04` under `~/keruba-oracle/`.

A clean checkout at `d14ed97` produced the same disk kernel bytes as
the Alpine comparison. Its four-CPU [ext4 run](../compat/results/README.md#persistent-ext4-storage)
passed all 44 applicable checks and independent review. The 39 guest
workloads agreed with the earlier four-CPU results after excluding
disk digests. Of 100 Keruba and 94 Linux boots, 190 left clean disks.
The four intentional interruptions left the expected recovery markers.
All five host filesystems were clean. The run passed 268 ordinary Rust
tests, all 15 fixture-dependent tests and seven formatter tests. All
16 tests of the reviewer passed. The network-enabled kernel separately
passed 274 ordinary Rust tests.

## Native x86-64 userspace

**31 December 2026 UTC.** The [Alpine and Ubuntu results](../compat/results/README.md#ubuntu-and-alpine-on-x86-64)
at `2ada175` add musl and glibc programs on native x86-64. Alpine 3.25.1
started OpenRC, ran an SSH session with a terminal and installed packages
offline. Ubuntu Server 26.04.1 LTS reached Bash with systemd and journald
on both one and four CPUs. Its full root contained 623 installed packages.
Linux and Keruba booted the same disks in both orders. Each journal kept
both boot IDs in the active file. The x86-64 runs did not exercise journal
rotation. A Python service also ran after a systemd daemon reload.

These runs use QEMU 9.2.1 with KVM on a Ryzen 7 3700X. Ubuntu uses the
local console with cloud-init and SSH disabled. These captures preceded
shared-address-space threading. Physical x86-64 boot remains open.

### Earlier x86-64 checks

The [q35 results](../compat/results/README.md#x86-64-on-q35)
at `00fb8e2` and [signal comparison](../compat/results/x86_64-context-2026-12-31.json)
at `7851636` passed independent review. They established paired evidence
for the same 19 [behaviors](../compat/linux-matrix.json) on both architectures.

- `82a2322` added the PVH entry, private address spaces, CPL3 syscall
  and interrupt frames, x86-64 ABI and signals, local APIC workers and
  VirtIO PCI. `cbe3af4` parked idle workers with STI and HLT and added
  wakeup IPIs. Over an eight-second idle interval with four CPUs, QEMU
  process usage fell from about 295% to 5% of one host CPU. A shell
  command after the interval and all worker shutdowns succeeded.
- `b89d5ac` reproduced the seven pinned guest inputs. The four Keruba
  images reproduced byte for byte in separate directories on each build
  host. Linux-built and macOS-built images have different digests.
  The AMD64 host ran the native Rust suites for the serial, disk,
  network and combined builds. Their non-fixture counts were 143, 265,
  161 and 270. All 15 fixture-dependent cases ran with real images.
- All 34 userspace checks passed with guest programs compiled on Linux.
  The 21 batch results, raw ash transcript, SSH streams and PTY output
  match the AArch64 records. All 32 additional signal boots matched.
  An earlier run at `e09ad0e` failed just the immediate Linux echo on
  zero-based iteration 486. The byte comparison and timing stayed fixed.
- All four storage profiles passed with the same disk kernel. Across
  776 boots, 760 filesystems were clean and 16 deliberately interrupted
  images required recovery. The seven-boot [journaled round trip](../compat/results/cross-ext4-2026-12-31.json)
  moved one volume from ARM to x86 and back. The public launchers also
  passed a five-boot walkthrough from a fresh home directory. Keruba
  created the root and SSH wrote a reply. Linux read both files with
  the image attached read-only.
- A Linux serial shutdown once lost output when the test queued `exit`
  before the shell reported success. `620675d` waits for the complete
  status line. The initial KVM wrapper left three test VMs running
  after deliberate power cuts. All three were stopped. The accepted
  runs used a launcher that directly executes QEMU so the test owns
  the process it stops.
- On Apple Silicon, QEMU 11.1.4 with TCG passed 31 four-CPU smoke boots,
  a serial BusyBox session, journaled root reboot and all ten SSH
  launcher tests. Docker Desktop needed the amd64 copy of the pinned
  Alpine image for the x86 helper. `00fb8e2` documents both platforms
  and exposes the standalone x86 fixture commands.
- At `55b9714` on Apple Silicon, Keruba installed 402 applet links on
  a 64 MiB journaled volume, booted the disk without an initrd and
  handed it to Linux for a read-only check. Four more boots exchanged
  a compressed application tree on a copy. The original disk passed
  the offline checker. A four-CPU serial session booted it read-only.
  A separate four-CPU Dropbear session ran BusyBox from `/mnt` and
  counted all 402 applets. After both sessions the disk still matched
  the installer's output byte for byte. On a writable copy, a file
  from the serial shell reached the SSH session. The reply written
  over SSH survived a direct disk reboot. Linux 6.12.121 also booted
  the same volume and read both files. All four filesystem checks
  passed. The [installer reviewer](../compat/x86_64/review_install.py)
  independently checked the seven installation and exchange boots.
- The original x86-64 banner and panic probes passed on QEMU 11.1.4.
  The six matrix tests and 64 x86-64 host tests passed on both hosts.

### AArch64 regression checks during the port

At `00fb8e2` the 29-check network run and all 12 dedicated SMP boots
passed review. Both formatter profiles passed seven tests. Earlier
combined ARM runs each had one Linux reference failure and one skipped
Keruba pair. Linux reordered the Ctrl-C echo on three CPUs twice and
on four CPUs once, including the 100 ms pause. The expanded run passed
both 500-interrupt tests and 25 successive SSH logins. Two separate
Keruba boots at each affected CPU count matched accepted Linux references
using the same archive and kernel digests.

A final combined run had 39 passes, three Linux failures and three
skipped pairs. The Linux console placed `^C` after the newline on two,
three and four CPUs. Both immediate 500-interrupt runs, the 25 SSH
logins and the 12 dedicated SMP boots passed. Separate Keruba runs
matched the accepted transcripts and all 21 cases twice at each
affected CPU count. The combined runs remain failed. Raw captures
and review logs are kept under the ignored
`target/integration/x86_64-2026-12-31/` directory.

## Persistent storage

**31 December 2026 UTC.** The [disk comparisons](../compat/results/README.md#persistent-ext4-storage)
at `552967c` with four CPUs and `3bd600d` with one passed review. Both
used the same kernel binary. The recorded measurements agreed across
all 44 applicable checks. Each run used 100 Keruba boots and 94 Linux
boots, including four forced interruptions. All 190 other guest checks
and five host checks reported clean filesystems. Each host suite passed
252 ordinary Rust tests, all 15 fixture-dependent Rust tests and seven
formatter tests. The reviewer passed its 16 tests. Only the named ext4
cases have new entries in the [matrix](../compat/linux-matrix.json).
The earlier `899ce1c` and `761c9a9` checks passed review at 170 and
182 boots as the test suite grew.

The [SSH disk comparison](../compat/dropbear/README.md#shared-ext4-data-disk)
passed with one and four CPUs using `552967c` kernel sources.
Keruba created a 65,539-byte file, Linux appended 8,193 bytes through
a hard link and both read the same 73,732 bytes under both names.
Neither read-only boot changed the image. The independent x86-64
banner and panic-path smoke tests passed.

### Development history

- `4f11572` mounts a single non-journaled ext4 disk on the RAM root.
  `b981cf9` boots `/sbin/init` from the raw disk without an initramfs.
  On one and four CPUs, Linux and Keruba each read files the other wrote.
  The [root test](../compat/ext4/ROOT.md) also checked that a read-only
  boot preserved every byte. Linux needs an explicit read-only remount
  before the fixture calls `poweroff -f`. A zero checker status alone
  missed stale counters on the first Linux forced poweroff. The runner
  now checks the superblock state and the full five-pass report.
- `91661bd` exercises busy unmounts, cross-device links, rename, holes
  and open files. `62c3074` adds space accounting, the mount table and
  nanosecond times. The read-only BusyBox view matched the raw counters.
- `92725f3` extends the boot geometry proof to disk roots. The
  [record proof](../verification/ext4-record/README.md) covers one
  directory step. `50ef6c0` separates on-disk inode capacity from the
  limit on live files.
- The [modern profile](../compat/ext4/README.md) accepts the pinned
  formatter's 64-byte group descriptors, resize inode and metadata
  checksums with the journal disabled. The 4,096-inode variant passed
  four direct boots, four mounted-disk interoperability boots and four
  Keruba mount-lifecycle boots. The checker accepted every saved disk.
  Host writeback also passed with a separate checksum seed and a
  depth-one extent tree.
- `24a8d3c` boots a clean journaled root read-only and `bd4abc1` adds
  reproducible journal fixtures. Keruba booted a fresh image on four
  CPUs and a Linux-written image on one without changing either hash.
  The [remount matrix](../compat/ext4/REMOUNT.md) passed twelve cases
  on the two non-journaled formats, with one or four CPUs.
- Journaled ext4 passed direct-root, mounted-disk and lifecycle runs on
  four CPUs. The [recovery tests](../compat/ext4/RECOVERY.md) used an
  interrupted Linux root and three captured Keruba disk states. Both
  kernels discarded an uncommitted creation and recovered the exact
  bytes after commit and during checkpoint. The host test also replayed
  all 24 individual write prefixes of the creation. These are runtime
  results under a complete-block, ordered-flush model.
- `3dfc897` uses the linked transaction planner. The combined network
  and disk image mounted a journaled data disk during Dropbear startup
  on four CPUs. Linux read the file created through the local console
  and appended a line. A read-only Keruba SSH boot saw both lines and
  left the whole disk byte-identical.
- The [indexed directory test](../compat/ext4/INDEXED.md) grew four
  leaves and 64 files on Linux. Keruba read every file from a read-only
  copy, then edited a writable copy on four CPUs. Linux checked the
  resulting three-block linear directory. All four disk checks passed.
- `d810264` checks wraparound of the journal ring and sequence counter,
  committed revokes, later writes and uncommitted revokes. The two
  host replay tests passed.
- The [attribute test](../compat/ext4/XATTR.md) alternated Linux and
  Keruba on a journaled disk for four boots. File and directory values,
  hard links, removals and mode changes survived. All four offline checks
  passed and the last read-only boot kept the same digest.
- The [four-group run](../compat/ext4/GROUPS.md) on a 16 MiB journaled
  root passed four boots at four CPUs. A 6,562,680-byte file crossed
  three allocation groups. Linux verified the contents and moved a hard
  link. Keruba checked the data after that move and removed the test
  tree. Every group's free block, free inode and directory counts returned
  to their initial values. The last read-only boot preserved the image.
  All 195 ordinary disk-profile host tests passed on the default test
  stack after moving the replay scratch arrays out of the clean mount.

- On the 512 MiB journaled root, the fourth group supplied 1,604 blocks
  for a directory and its file. Linux compared all 6,562,680 bytes above
  block 98,303. Four single-CPU boots passed, with clean checks and the
  initial block, inode and directory counts restored after cleanup.
- The [file I/O probe](../compat/ext4/FILEIO.md) passed on a journaled
  disk across four single-CPU boots with the `cb22d37` kernel. It
  exercised writes across a block boundary, shrink and regrowth, shared
  offsets and continued writes after unlink and replacement. The final
  read-only boot preserved the hash. Every offline check passed.

- In the [capacity test](../compat/ext4/CAPACITY.md), Keruba wrote a
  filler of 11,481,088 bytes to a 16 MiB journaled image. With one block
  free it accepted 4,096 of 8,192 bytes and then reported `ENOSPC`.
  After truncating the filler by 8,192 bytes, Keruba reused both blocks.
  Linux verified all bytes and space accounting on read-only media.
- `95cec0c` frees RAM on nonzero truncation and accepts the largest
  fitting contiguous prefix when the full request exceeds the arena.
  The 201 ordinary disk-profile host tests passed on the default stack.

- The fragmented-disk regression previously accepted 20,480 bytes with
  five isolated blocks left and no room for an extent leaf. The shared
  [allocator](../kernel/linux/src/ext4/allocation.rs) now admits 16,384,
  then accepts the last page once another block is freed. The VFS keeps
  less than 28 KiB of optional placement data for this preview.

- Linux and Keruba recovered separate copies of the same journaled
  [orphan list](../compat/ext4/ORPHAN.md) in a four-CPU run. Both freed
  the two unlinked inode slots and reported the same free blocks and
  inodes. Linux then read the Keruba copy without changing its hash.
  A separate host run remounted successfully after all 26 interruptions
  of a single-CPU Linux specimen's cleanup, one per whole-block write.

- An open unlinked regular file now keeps its block and inode charges
  through sync and descriptor duplication. Closing the last reference
  releases both. Linux and Keruba agreed on both counters in the
  four-CPU file I/O run. The default host stack passed all 206 ordinary
  tests, including a near-full disk with a held file.

- Keruba booted a [48 MiB journaled root](../compat/ext4/CACHE.md) on
  four CPUs with over 20 MiB of regular files. The guest compared the
  data twice in opposite orders, executed a script, changed links and
  permissions, appended and truncated. Linux checked the edits. The
  read-only Keruba boot left the disk unchanged, and all four offline
  checks passed. The disk profile passed 210 ordinary host tests.
  A separate single-CPU 64 MiB run added four more files totaling over
  20 MiB without intervening sync calls. Both kernels verified the
  results, including all four clean offline checks and a stable final
  read-only image hash.

- Large [sparse-file operations](../compat/ext4/RANGE.md) passed on
  classic, modern and journaled profiles with four CPUs. A 16 MiB disk
  held files of 32 MiB and 64 MiB logical size. Keruba changed bytes at
  distant offsets, truncated and regrew a file, appended, created a link,
  copied data through `sendfile` and checked private mapping semantics.
  Linux verified the edits and made changes for a read-only Keruba boot.
  All twelve offline checks passed, as did 222 ordinary host tests.

- Keruba created a [two-entry legacy orphan list](../compat/ext4/HELD.md)
  for open files of 24 and 32 MiB. After simulated power loss Linux and
  Keruba each freed two inodes and two blocks, retaining one marker.
  Both the four-CPU single-group and one-CPU four-group runs passed.
  The host suite passed 227 ordinary tests including the 32-entry limit
  and reuse of a slot after close.

- [Space reservation and hole punching](../compat/ext4/FALLOCATE.md)
  passed on all three formats. The four-CPU runs used 12 boots, each
  followed by a clean offline check. Linux and Keruba checked shared
  file contents and allocation counts across reboot. The host suite
  passed 235 ordinary tests, including a write to a preallocated block
  on a full disk and the 32,767-block unwritten extent limit.

- The clean `c113726` run passed all 36 applicable disk checks.
  Independent review counted 80 Keruba boots, 74 Linux boots, 150
  clean offline reports and four intentionally dirty interruptions.
  The Linux orphan specimen retained pre-transaction free counts in
  its superblock. Its group descriptor showed three allocated blocks
  and inodes. After recovery both kernels retained only the marker
  and agreed with the updated group counts.
- With the `5d80509` kernel, the [SSH disk check](../compat/dropbear/README.md#shared-ext4-data-disk)
  passed at both one and four CPUs. Two writable and two read-only boots
  agreed on data, permissions and link counts at each step. The disk was
  clean after each unmount and unchanged across both read-only boots.
  The serial build passed 128 host tests. The combined network and disk
  build passed 242 ordinary host tests and Clippy with warnings denied.

- Disk builds now keep 1,024 inode slots and 1,536 names in fixed boot
  storage. A native test filled the last inode and last name, reopened
  the disk and checked link counts and reuse. Processing a large batch
  of symlinks exposed repeated scans of the entire file arena. Sorting
  the occupied slots once per placement lowered the debug library suite
  from 81.95 seconds to 2.70 seconds in two local trials.
- The journaled [BusyBox installation](../compat/ext4/APPLETS.md)
  passed four direct boots each with one and four CPUs. Linux verified
  all 402 links and renamed the directory. Keruba read the marker with
  the installed `cat` and changed two names. The final read-only Linux
  boot preserved the disk. A separate four-CPU run with a 512-inode
  image passed all four boots with just five free inode slots at the
  end. The integrated host tests passed 242 cases with disk support
  and 129 without it.

- The [guest installer](../compat/ext4/INSTALL.md) populated blank
  journaled disks from the running Keruba RAM root. The `899ce1c`
  disk kernel passed with one CPU and 32 MiB, then four CPUs and
  16 MiB. Each run left 436 of 4,096 inodes allocated. Keruba and
  read-only Linux booted the installed disks without initrds, verified
  all 402 BusyBox applet names and link targets and agreed on PID 1.
  All six offline checks passed. The read-only boots preserved both
  disk hashes. All five host checks for the installer passed.

- Removing the last name of a small resident file used to detach it
  from the disk. A test reproduced `EOPNOTSUPP` on a later reservation
  through the open descriptor. Both resident and uncached regular files
  now share the orphan list. The test reserved another page after
  unlink, grew the file to a sparse 64 MiB and checked all space was
  returned on close, with and without an initial sync. All 243 ordinary
  disk tests passed.

- `909de7c` handles some writes that would otherwise need a new extent
  leaf on a full disk. A four-extent case now initializes the reserved
  page in place. If the extra metadata still cannot fit, the failed
  plan leaves the disk unchanged. See the [limits](../compat/ext4/FALLOCATE.md).
- `db0e404` adds unnamed files. `dab61d6` adds atomic name exchange.
  [Publication](../compat/ext4/PUBLISH.md) passed a four-CPU journaled
  run and a one-CPU classic run. Both compared zero-link inode writes,
  link-by-descriptor, last unlink, space reservation and directory swaps
  with Linux. A four-CPU modern run also passed the extended checks for
  publication through proc and failed exchange requests. Twelve offline
  checks passed. The disk build passed all 252 ordinary tests with the
  default host stack and Clippy with warnings denied.
- During development one parallel native run at high host load reached
  the 15-second deadline in `two_threads_round_trip_every_word`. The same
  test took 2.34 seconds in isolation. The full suite passed sequentially
  and again in parallel with the original deadline and checks.

- In the [publication recovery test](../compat/ext4/RECOVERY.md),
  the host recovered the starting state and all 40 complete write prefixes
  for one sync with 17 journaled home blocks. The same sync exchanged
  a directory and a file while publishing a new inode over a live one.
  The four-CPU, one-group run passed all 16 boots. Both kernels recovered
  inode 101 before commit and inode 107 after commit and during checkpoint.
  Each released exactly one inode and one block. The reviewer verified
  the two inode identities against the bitmaps and all six image digests.
  A second 16-boot run with one CPU and four block groups passed. In
  that run both kernels selected inode 101 before commit and 102 after
  it. The host again recovered all 40 writes and the initial state.
- With the publication tests integrated, 133 ordinary host tests in the
  RAM build and 257 in the combined network and disk build passed.
  Both passed Clippy with warnings denied.

- Keruba installed and booted a 64 MiB journaled root with all 402 applets
  on four CPUs. Pinned Linux verified it read-only. On a second copy the
  interactive shell created, linked and renamed a file. The next boot
  preserved its bytes, mode 0600 and link count of two.
- The [archive check](../compat/ext4/INSTALL.md#install-a-compressed-tree-across-two-kernels)
  passed all seven four-CPU boots and nine host tests. The three initial
  boots used the installed image. The other four exchanged a compressed
  application on a separate copy. Both kernels ran the extracted binary
  and agreed on the hard-linked settings. Linux verified the deployment
  read-only. Each boot left a clean filesystem.
- In an earlier manual trial, exiting the Linux login after `sync` left
  the journal recovery flag set. The offline check rejected the image.
  Keruba recovered a copy of those exact bytes and installed the update.
  Linux verified it read-only. The repeatable test remounts Linux's root
  read-only before the forced poweroff, as in the other disk-root tests.

## Proof status

The [inventory](../verification/inventory.json) has **69 verified claims,
six conditional claims and 18 specified without proof**. Of 36 open
obligations, thirteen concern the Linux personality and platform. User copies need stable
mapping observations. Mailbox transfers need the atomic and cell adapters
to match the checked model. Both CPUs depend on faithful timer, frame
and page-table observations.

- On the Xavier, the [fixed-pool descriptor proof](../verification/xavier-leaf/README.md)
  checks which private frames and permissions a page-table entry represents.
  The [disk proof](../verification/xavier-root-window/README.md) checks
  that each 4 KiB access stays between the guards on NVMe or eMMC given
  a valid partition and capacity. The [capture proof](../verification/xavier-capture-window/README.md)
  checks that different video slots stay disjoint and the supplied
  timestamps bound the copy to less than 40 ms. The [GPU
  proof](../verification/gv11b-gpfifo/README.md) checks the address and
  extent of one command fetch on the GV11B. The [queue proof](../verification/gv11b-cursor/README.md)
  checks index wraparound and which observations complete a copy.
  The [host1x proof](../verification/nvgpu-sync/README.md) checks when a
  32-bit counter has passed a fence and which increment the driver can
  accept after a submit, including the transition through zero. The
  [KMS proof](../verification/xavier-color/README.md) checks the
  calculation of the three output colors and opaque alpha for one
  pixel. The [NvMap proof](../verification/nvmap-registration/README.md)
  checks the length and address arithmetic for registering existing
  pages with the GPU. It leaves the actual mapping and its lifetime
  to the kernel. The [GV11B lane proof](../verification/gv11b-pairs/README.md)
  checks how a channel number selects a reserved pair and a position in
  that pair. A separate model checked every reachable table in the
  six-pair allocator. The [DRM handle proof](../verification/drm-syncobj-handles/README.md)
  checks that growing the table or removing one sync object preserves
  the handles and fence state of other objects. Ten changes to the
  implementation each failed a contract. The [framebuffer proof](../verification/drm-closefb/README.md)
  checks that closing a selected ID hides it from the application and
  keeps the same backing. A failed release preserves the selection.
  A successful retry clears that reference once. The proof assumes
  the VFS honors the result it returns. Display calibration, device
  behavior and clock accuracy remain hardware tests.
- [Memory placement](../verification/mmap-placement/README.md) checks
  how a first-fit search skips occupied pages without losing small holes.
  The caller must report the occupied pages correctly and rewind the
  search before a mapping disappears.
- [Local socket sends](../verification/unix-send/README.md) check which
  bytes fit in the queue and where they go when it wraps. The proof
  stops before the copy and the wakeup of a waiting reader.
- [UDP batches](../verification/datagram-batch/README.md) compute both
  addresses for each Linux message with checked arithmetic. The loop
  stops at the first failed operation and returns exactly the number
  completed, or that error if none succeeded. The proof treats the
  operation as a callback with an arbitrary outcome.
- [Interrupted calls](../verification/futex-wake/README.md#restoring-registers-on-interruption)
  restore the saved native number and all six arguments on restart.
  The same step returns a negative error in slot zero on interruption
  and leaves every register intact if the PC is too small to rewind.
  The ABI, inputs and restart decision are supplied to this step.
- [Serving the two traps](../verification/selection/README.md#serving-the-two-traps)
  checks that both time charges precede either handler. A sibling
  fault takes priority over a syscall. After an arbitrary first
  handler, only a matching live identity gets the other trap.
  The proof assumes the adapters implement those observations and calls.
- [Paired reply collection](../verification/handoff/README.md#collecting-a-paired-reply)
  connects issue to the post, the local check, the wait, the mailbox
  read and recovery. A failed local check leaves an early reply unread.
  A wrong reply read after local withdrawal still holds the worker
  reservation. The hardware and mailbox adapters remain assumptions.
- [CPU 0's local check](../verification/handoff/README.md#checking-the-local-page-table)
  links both reservations to entry, the trap and the observed switch
  back to idle. A worker can finish first. If CPU 0's readback fails,
  even the worker's exact ticket leaves both attachments reserved.
- [Priority inheritance](../verification/pi-donation/README.md) follows
  chains of waiting threads. Given the owner of each lock, the blocked
  donors and their base priorities, the calculation gives each owner the
  best priority that reaches it. Proving that the kernel supplies the
  right graph and transfers each lock correctly remains open.
- [Weighted turns](../verification/priority/README.md) check credit
  accumulation and the debit for a single dispatch at both task limits.
  When neither operation saturates, the sum of all credits is unchanged.
  A masked or out-of-range second choice leaves the whole table alone.
  This does not give a bound on elapsed time or long-run CPU shares.
- [Descriptor table splits](../verification/resource-lifetime/README.md#splitting-a-shared-descriptor-table)
  share the owner-count proof used for VM replacement. A successful split
  transfers an unbound copy to just the caller, with a new record lock
  identity. The proof starts after copying descriptors and taking open
  file references.
- [Futex entry](../verification/futex-wake/README.md#preparing-and-applying-a-request)
  connects the retry check, all user accesses, a single clock sample and the
  resulting task table. A saved wait wins even if the registers describe
  a fresh wake. With [wake-op](../verification/futex-wake/README.md#updating-a-word-and-waking-two-queues),
  the two batches complete distinct waiters even when the keys are equal.
  Verus checked 116 items at each task limit. The VM and
  clock adapters, raw syscall routing and serialization across successive
  turns remain assumptions.
- [Robust list cleanup](../verification/futex-wake/README.md#walking-a-robust-list)
  checks the exact requests for header reads, link fetches, lock accesses
  and wakes on exit and exec. The bounded loop handles a pending lock
  last, even on a circular list. The proof takes the thread slot, TID and
  registration as inputs. It assumes accurate VM access results.
- [Thread ID cleanup](../verification/futex-wake/README.md#clearing-the-thread-id)
  checks the exact order and arguments of the store and wake requests on
  both task limits. The proof assumes a resident VM, the correct owner
  count and accurate access decisions. It does not establish the state of
  the page tables or the memory effects of the adapter.
- The [reservation and return checks](../verification/handoff/README.md#returning-to-a-live-thread)
  at `c5cb096` verified 68 items, rejected 117 altered implementations
  and passed 77 hosted tests. Recovery checks the saved context and
  translation root before removing a reservation. A paired return also
  needs the local CPU's withdrawal. The proof takes the architecture's
  register contents and the switch to idle translations as inputs.
- At `4ff867b`, selection binds the winning slot to its recipient and
  translation root. The [selection checks](../verification/selection/README.md)
  verified 34 items and rejected 23 edits for each task-table size.
  The [handoff suite](../verification/handoff/README.md#returning-to-a-live-thread)
  verified 57 items and rejected 75 variants. A changed identity or a
  missing half of the context prevents withdrawal. A matching receipt
  restores the same execution identity and root with new registers.
  This assumes accurate field projections, root checks and trap registers.
- The [thread membership suite](../verification/thread-members/README.md)
  verified 45 items, rejected 29 altered implementations and passed 58
  hosted process tests. It now verifies the two loops used by `exec` and
  group exit. The kernel checks the full membership before any changes.
  It then requests wait cancellation once per member and retirement once
  per sibling, in that order. The walk keeps the caller alive at every
  step and checks the exact remaining word after each retirement. The
  task projection and the effects of the callbacks remain open.
- [Shared exec](../verification/resource-lifetime/README.md#replacing-one-shared-vm-owner-at-exec)
  moves one task to a fresh VM and replaces its registers. The old VM
  remains live. Every previously consistent owner still has an accurate
  reference count. The proof checks the two-slot update after sibling
  retirement. It assumes the supplied context and VM belong together.
  The resource suite verified 31 items at each table size and rejected
  all 106 altered implementations across the two runs.
- At `4da7c1d`, the [resource lifetime suite](../verification/resource-lifetime/README.md)
  checked 29 items at each table size. The two runs rejected 72
  altered implementations and passed 34 RAM and ten Server tests.
  The proof covers both key types in the task table. The selected count is above one exactly when another slot
  has the same key. CPU 0 checks that count before worker assignment,
  thread ID cleanup, descriptor splitting and teardown. A stopped parent
  still counts, as does a task whose registers are with a worker.
  The earlier detach check at `b5a1833` covered 25 items at each size,
  rejected 50 variants in total and passed 24 RAM and nine Server
  tests. Its detach step composes
  both array operations with thread membership removal. It checks that
  only the last owner receives each payload and a rejected detach leaves
  both pools and all supplied fields unchanged. The actual file close
  and page-table destruction remain outside this result.
- The [futex suite](../verification/futex-wake/README.md) checked
  enrollment, expiration, selection, cancellation, resumption and
  requeue at both task limits. It also checks TID reservation and
  the one-word decision on robust mutex owner death. Each profile
  reported 53 verified items and rejected 61 changed implementations.
  Native tests passed in both configurations. This assumes accurate
  key, word and clock observations on the CPU 0 snapshot. Those
  earlier checks started after syscall decoding and assumed the link
  to prior sequence numbers.
- The full verifier passed at `df7defa`, the kernel used for the
  [final LTP comparison](../compat/results/ltp-20260930/after/), and
  again at `a28054c` with the stronger [shared mapping proof](../verification/shared-budget/README.md).
  Both runs checked the same kernel code. Verus reported 846 and
  847 verified items respectively across the same 27 linked suites.
  Both rejected 254 altered variants, six leaf changes and eight
  user-copy changes. The standalone suites and their host tests
  passed on both revisions.
- The strengthened proof extends an existing claim. Given accurate
  page counts, fresh anonymous pages consume one shared slot each
  and leave file writeback reservations unchanged. The proof does
  not establish the accuracy of the counts, the lifetime of aliases
  after a fork or page-table updates. The [Ubuntu tests](../compat/ubuntu/cloud.md#exercise-syscalls-from-ubuntu-python)
  exercise shared and private memory across a fork on both platforms.
- The [q35 bank proof](../verification/x86-banks/README.md) checked
  the two-bank and four-bank builds separately. Each reported 60
  verified items. Nine changed implementations failed verification.
  The two new claims cover private page encodings and immutable
  text pages, including q35's split physical text range.
- The full verifier passed at `2ada175`, the kernel used for the
  [x86-64 distribution runs](../compat/results/README.md#ubuntu-and-alpine-on-x86-64)
  and the [first LTP run](../compat/results/ltp-20260930/README.md).
  Verus reported 846 verified items across 27 source-linked suites.
  The checks rejected 254 altered variants, six leaf changes and eight
  user-copy changes. The inventory above counts the distinct claims.
- The same run checked the standalone byte-range,
  authority and memory-planning code. Verus reported 1, 217 and 60
  verified items respectively. All 33 tooling tests, 28 authority
  tests and 24 planner tests passed. These components each have their
  own assumptions about the rest of the system.
- The [shared mapping limit proof](../verification/shared-budget/README.md)
  checks the decision used during journal rotation. Given accurate
  counts, an alias uses one cache page and one reservation for each
  distinct writable file page, even with multiple mappings. Verus
  verified five items and rejected nine altered decisions. Native
  tests compared the page scan against a bitmap for 81 layouts and
  ten ranges per layout. The scan itself is outside the proof.
- At `fb19299`, all 25 source-linked suites passed. Verus reported
  721 verified items across those suites. The [block transfer checks](../verification/block-range/README.md)
  were then rerun with the 64 KiB Server limit in both directions.
  They verified 11 items, rejected 14 altered versions and passed seven
  native queue tests on each of Arm disk, Arm Server and x86-64 disk.
  Bounds on sector ranges do not establish that DMA or storage completed.
- The [shared page proofs](../verification/shared-cache/README.md) cover
  the small kernels' 512 anonymous slots and the large kernels' 4,096
  base and 7,680 optional slots. Verus verified 26 items. The tests reject
  15 changed implementations and enumerate all addresses for each root
  profile. The low bank stays between the image and the private pool
  given the stated endpoints. The optional file cache excludes every
  byte of the supplied device tree and initrd. Using those decisions
  and installing the mappings remain separate work.
- The [Arm text snapshot check](../verification/text-leaf/README.md)
  verified 34 items and rejected seven altered encoders. Its host test
  covered each of 4,095 frame indices with all four permissions. It
  checks the descriptor encoding only. The separate private page checks
  now cover one, two and four banks. The task selection checks cover
  tables of both 16 and 32 slots.
- The full run with the two suites introduced at `6268b0c` passed
  all 23 source-linked suites. Verus verified 596 items. The controls
  rejected 182 altered variants, six leaf changes and eight user-copy
  changes. The [ELF load proof](../verification/elf-load/README.md)
  accounts for 19 items and 11 variants. The [file mapping
  proof](../verification/file-tail/README.md) adds 45 items and nine
  variants. These results cover segment placement, plan admission,
  reservation words and fault classification. Parsing an entire ELF,
  running musl, delivering signals and booting Alpine have test evidence
  only. The standalone byte-range proof, 217 authority items, 60
  memory-planner items, 28 authority tests, 24 planner tests, 33 tooling
  tests, external API, identity and structure checks also passed.
- With the proof and kernel sources at `5303193`, all 21 source-linked
  suites passed. Verus verified 532 items. The negative checks rejected
  162 altered implementations plus six leaf and eight user-copy
  variants. The full verifier also passed the standalone byte-range
  proof, 217 authority items, 60 memory-planner items, 28 authority
  tests, 24 planner tests and 33 tooling tests. The external API,
  instance identity and planner structure checks passed.
- The [x86-64 user leaf suite](../verification/x86-leaf/README.md)
  at `ae40a31` added 35 verified items and eight rejected variants.
  Native tests covered all 65,536 frame and permission combinations.
  Page walks, TLB effects, register save and restore, CPU startup and
  device I/O remain outside this proof.
- At `f9818ba` all 20 source-linked suites passed. Verus verified 497
  items and rejected 154 altered variants. The ten storage suites
  account for 114 items and 85 variants. The full verifier also passed
  the standalone byte-range check, 217 authority and 60 memory-planner
  items, 28 authority tests, 24 planner tests and 33 tooling tests.
- The [publication proof](../verification/journal-order/README.md)
  covers the sequence from the log flush through the empty header and
  possible persisted writes at each action. For one transaction the
  abstract replay rule selects the new value for any journaled home
  block exactly when the transaction's marker persisted. Verus verified
  ten items and rejected six altered sequences and seven changes to
  the model. Native tests exercised all 15 I/O failure positions for
  one redo block and a separate ordered-data case. The proof assumes
  the adapter contracts and valid records. Proving the physical device
  and concrete recovery path remains open.
- At `899ce1c`, the 19 linked suites verified 487 items and rejected
  141 altered implementations. This includes 104 items and 72 altered
  implementations in the nine storage suites before the publication proof.
- The [journal replay proof](../verification/journal-replay/README.md)
  passed 15 checks and rejected seven altered implementations. It
  covers the update selected at commit for one home block. A native
  scan test also checks three committed transactions followed by an
  incomplete one.
- The full verifier passed at `c113726` with 17 linked suites and
  the standalone authority and memory planner checks. All 28 authority
  tests and 24 planner tests passed.
- At `5d80509`, the pinned verifier passed all 18 linked suites with
  472 verified items and rejected 134 deliberately altered implementations.
  The eight storage suites account for 89 verified items and 65 rejected
  variants. This leaves file placement, journal ordering, replay and the
  device contract open.
- The [extent-length proof](../verification/ext4-length/README.md)
  passed seven Verus checks and rejected six changed implementations.
  A separate native test covers all 65,536 raw length values, including
  the boundary between initialized and unwritten extents.
- The [range-edit proof](../verification/ext4-window/README.md) passed
  seven Verus checks and rejected eight altered implementations. It
  links admitted write ranges to the source and destination slices
  copied on each page, and bounds the retained data before EOF.
- The [cache rotation](../verification/ext4-packing/README.md) suite
  verified six obligations and rejected five changed implementations.
  It assumes packed input extents and Rust slice rotation semantics.
  Within that scope it checks byte destinations, bounds and disjointness.
- The [free-block search](../verification/ext4-search/README.md) passed
  seven Verus checks and rejected seven altered implementations. It
  selects the first clear bit in circular order, changes just that bit
  and leaves the bitmap and cursor unchanged on exhaustion.
- The [ext4 block group proof](../verification/ext4-groups/README.md)
  passed 34 Verus checks and rejected nine altered implementations.
  It covers accepted geometry, block coverage
  through a partial final group, bitmap bounds and inode lookup.
- The [journal planner](../verification/journal-plan/README.md) passed
  17 Verus checks and rejected twelve altered implementations. Its
  arithmetic leaves space for both a commit and a terminator. A
  1,024-block log accepts up to 1,016 payload blocks.
- The [block transfer proof](../verification/block-range/README.md) checks
  device capacity, sector bounds and transfer cursor arithmetic. It passed
  nine checks and rejected eleven altered implementations. Actual DMA and
  storage durability still rely on the device contract.
- The full pinned verifier passed at `cb8bd32`. This includes ten linked
  suites, byte-range arithmetic, 33 compiler tests and the standalone
  authority and planner suites. Verus checked 217 authority and 60 planner
  obligations. Their 28 and 24 host tests passed.
- `24bab6a` adds a [shutdown proof](../verification/handoff/README.md#shutdown)
  for the reservation table. All ten linked suites passed again in a clean
  clone. The three SMP suites rejected 62 altered versions. The kernel
  and standalone proof inputs were unchanged.

| SMP suite | Verus checks | Altered versions rejected |
| --- | ---: | ---: |
| [Execution reservations](../verification/handoff/README.md) | 38 | 30 |
| [Mailbox ownership](../verification/exchange/README.md) | 17 | 17 |
| [Task selection](../verification/selection/README.md) | 22 | 15 |

Use `python3 -B verification/verify.py --status` for the inventory and
the [verification instructions](verification.md) to rerun the proofs.
These counts describe local contracts. The whole dispatcher, page-table
maintenance, interrupts and userspace services remain unproved.

## Working checkpoints

- `f66edc8` fixes the shared scratch window. All 12 cross-frame regressions
  failed on the baseline. The 43 host tests and the full frame gate passed.
  The review for `976abc677613628b…` covered four LOADs, leaf stores,
  barriers, call order, mutations, A/B loads, scrub, withdrawal fault,
  terminal slot and fourteen vector scenarios. Activation stays static only.
- `fa41882` freezes the Linux 6.12.121 reference and static musl BusyBox
  1.37.0 corpus. Two offline builds each of BusyBox and Dropbear matched.
- `91f1bc5` boots an external initramfs. The 400-byte M3 fixture writes 11
  bytes including NUL and exits 42. The memory audit checks A/B replacement,
  stale access denial and scrubbed reuse after 130 fixture pages retire.
- `95e4860` runs Dropbear as PID 1 in the restricted VirtIO profile.
  `9a5dba8` tests host terminal and guest cleanup on hangup. Use
  `python3 -B scripts/linux_ssh.py` for a local SSH shell.
- `85a37c0` runs BusyBox as PID 1 for `python3 -B scripts/linux_shell.py`.
  The login tests caught stale argv in proc and missing IXOFF bytes.
- `88b7954` rejects unavailable RAM banks. The exec rollback audit checks 32
  late ENOMEM results, successful replacement and 298 retired pages.
- `a83d471` and `358c294` integrate the [Verus suites](verification.md)
  including the [copy decision](../verification/space/README.md#user-copies).
  The space run verified 69 obligations and rejected eight incorrect
  variants. All 18 memory tests passed.
- `3ac3f2e` recorded 31 checks. A clean clone passed the 28 standard checks
  and exposed path-dependent network images. `914d638` fixes package
  identities and registry paths. Both Images and the serial CPIO now
  reproduce byte for byte across checkout and Cargo cache paths on this Mac.
- `eae6167` checks exact metadata markers, exit and shutdown. `11f09b3` fixes
  the re-executed SSH worker's name. `8dd7eb9` checks process names across
  fork, fd exec, script interpretation, rename, unlink and link-slot reuse.
- `141112a` checks stop and start bytes on opposite sides of an explicit
  line-ready marker. The first metadata run in `metadata-proc-20261230-01`
  showed five wrong proc fd names. The extended transcript in `-03` matched
  Linux through alias replacement and parent removal. The host suite passed
  100 tests including final-close reclamation and reopen flags.
- `6ece546` retains the selected hard link on open. Executables now keep
  the same identity across fork and exec in `73da8d1`. `task-name-pair-05`
  passed four boots including proc reads and re-exec of an unlinked program.
  `e5a6f19` uses this four-boot driver for the metadata comparison too.
- `8b54344` links the [user leaf rules](../verification/retirement/README.md#user-page-descriptors)
  into the hardware backend. The retirement suite verified
  50 obligations and rejected six changes. Host tests enumerated all
  65,536 encodings. The 102 host tests, all 26 serial guest probes and
  the four-boot executable comparison passed on this change.
- `check-clean-e99a912` passed 29 checks. A manual shell check then found
  that numbered executable links failed while `/proc/self/exe` worked.
  `numeric-exe-20261230-01` recorded the difference. `fdd5b2b` uses the
  live process directory and its retained executable. A host regression
  checks stale directories after task slot reuse. All seven linked Verus
  suites passed in a clean checkout. The earlier full pass used identical
  inputs for the standalone authority, planner and byte-range checks.

## Multi-CPU execution

### Regression checks after ext4

- At `63e70f5`, the [one-CPU network run](../compat/results/arm64-2026-12-31.json)
  passed all 29 checks. Its serial and network images were byte-identical
  to those used at `c0d8772`. The [standalone SMP comparison](../compat/results/arm64-smp-2026-12-31.json)
  with these images passed all 12 boots. Eight applicable review tests
  passed. The test for integrated SMP evidence was skipped.
- The combined `--network --smp` run at `c0d8772` passed 38 of 42 checks.
  The two Linux references at two and four CPUs failed. Both two-CPU
  boots and the first four-CPU boot returned `\r\n^C` instead of
  `^C\r\n` at byte offset 87. The other 170 transcript bytes, exit 7
  and all 21 batch cases agreed. The runner skipped the two dependent
  pairs. The evidence reviewer rejected the run. All 104 guest probes,
  12 dedicated SMP boots and concurrent SSH comparisons passed.
- Two new Keruba boots at each skipped CPU count matched the accepted
  Linux observations from `check-smp-09`. This used the unchanged runner,
  identical CPIO and the `c0d8772` image. All 174 transcript bytes and
  21 batch cases matched. These separate comparisons leave the combined
  run failed.
- An earlier `8b8498e` run under load also failed. Linux inserted a timer
  diagnostic in the three-CPU transcript and unexpected output in the
  four-CPU batch. Metadata and concurrent Linux SSH tests timed out.
  Both passed in the later `c0d8772` run.

### Development history on multiple CPUs

- `9b1be88` validates the topology and starts per-CPU timers. All three
  M2 entry scenarios and the unchanged pinned frame probe passed.
- `3818e34` runs separate EL0 processes on up to four CPUs. The same
  BusyBox [SMP test](smp.md) passed on Linux and Keruba with two, three
  and four CPUs. The first four-CPU Keruba boot reported 25 migrations
  and timer returns on all four CPUs. A four-CPU Dropbear session passed
  the command, bulk transfer, terminal and graceful poweroff checks.
- `ed6d21f` exposes `--cpus` on both launchers. In `check-20261230-19`,
  Linux reordered the Ctrl-C echo. The next two runs exposed the two new
  symlinks in the expected inode counts and an unintended change to the
  1,287-byte burst. The affinity command now runs separately. Run `-22`
  passed all 29 checks and the evidence reviewer. The existing six M3
  and fifteen BusyBox batch cases all matched, including `getcpu`.
- `5df3522` links the [handoff proof](../verification/handoff/README.md).
  Verus verified 21 checks and rejected 16 altered implementations.
  The host memory suite passed 23 tests. The four-CPU serial and SSH
  consoles checked the inherited mask, a child pinned to CPU 3, the
  unchanged shell mask and four processors in proc. The extended
  shutdown workload passed 12 boots on both device profiles. Both
  four-CPU Keruba boots collected three outstanding processes.
- `11b7f26` integrates `--network --smp`. Run `check-smp-01` passed 32
  checks including both four-CPU consoles and a dozen paired boots
  using archive `3d710e9453294dfd…`. All seven evidence review tests
  passed. The two-, three- and four-CPU runs drained 5,021, 5,417 and
  5,813 frames respectively on each device profile.
- The [mailbox](../verification/exchange/README.md) now transfers an
  exclusive cell permit. The pinned verifier passed 17 checks and
  rejected 13 changes to the shared bodies and checked adapters. Three
  host tests exercise the raw operations. Both device profiles passed
  the paired SMP workloads. An additional four-CPU shell run interrupted
  a busy process pinned to CPU 3, returned to ash and parked all workers.
- In `ee76457` the read-only proc view includes CPU time and aggregates
  idle across processors. Run `check-smp-02` passed all 32 checks from a
  clean clone and all seven reviewer tests. The fourth program compares
  processor and idle time reporting. Both four-CPU kernels retired 6,397
  frames and collected three outstanding contexts on shutdown.
- The [scheduler proof](../verification/selection/README.md) verified 22
  checks and rejected 15 edits to the shared scans. The native tests
  checked every ready set and cursor, every four-CPU affinity and free
  mask pair, retries and excluded task states. The proof inventory now
  has 14 verified claims, two conditional and 18 specified without proof.
  The 31 open obligations include the connection between the running
  scheduler, the assembly boundary and the memory service.
- Run `check-smp-03` at `a3509d6` passed the 32 integration checks and
  seven review tests in a clean clone. A separate full proof run at
  `5df3522` failed to build the geometry host tests after their Verus
  check passed. Including `fdt.rs` by path selected the MMU backend as
  the parser's submodule. With an explicit path to `fdt/platform.rs`,
  26 geometry checks and 14 host tests passed. A new native rotation
  test also reaches the 16-decision bound at every starting position.
- `8fcc683` adds the register migration check. All 12 boots passed with
  the fifth probe. The `smp-ssh-01` runs compared a PTY and a simultaneous
  binary command on both four-CPU guests. The original PTY reported four
  CPUs and a pinned command reported one. A separate Keruba boot passed
  25 command sessions, all 25 disconnects and orderly poweroff. Each
  runner removed its temporary credentials.
- `c4c9b8c` replays the original BusyBox corpus at all four CPU counts.
  The first 12 additional boots matched the one-CPU baseline. The
  integration runs also exposed variation in the Linux console.
  In `check-smp-04` a Linux timer diagnostic appeared in the one-CPU
  metadata transcript. In `check-smp-05` (four CPUs) and `check-smp-06`
  (two CPUs), Linux moved the Ctrl-C echo past the newline despite the
  100 ms pause. Those three runs failed. The runner now continues
  independent comparisons after a failure and reports it at the end.
  It still requires an accepted Linux baseline for each Keruba pair.
- `1ed7fe7` stops a child on each secondary, changes its affinity while
  stopped and checks the continue event, resumed CPU and exit. All six
  programs ran on both kernels, at two to four CPUs, with and without
  VirtIO. `9c27e26` tracks the exact value in each mailbox transfer.
  `c37fe7f` moves the context into its execution reservation and proves
  exact recovery. Both rebuilt images passed all 12 boots. The handoff
  and exchange suites verified 23 and 17 checks respectively, rejected
  21 and 17 edits, and passed all 27 native memory tests including the
  three exchange tests.
- `check-smp-07` at `7b4a692` ran all 43 checks with stress enabled.
  The 16 frozen corpus boots matched, including the 174-byte terminal
  session and 21 batch cases. Both four-CPU device profiles collected
  three active workers and retired 8,487 frames. The overlapping logins
  and 25 consecutive Keruba logins passed. Keruba matched all 500
  immediate Ctrl-C trials. Linux matched 498, emitting `\r\n^Ckeruba$ `
  at indices 316 and 447. The raw streams agree with the event logs.
  The combined run failed and the reviewer rejected it.
- `3f6d3d4` derives CPU availability from live reservations. Its proof
  relates each worker bit to issue on the same snapshot. Verus checked
  35 obligations in that suite and rejected 25 altered versions. The
  28 native memory tests include every possible online count and busy
  set. Rebuilt four-CPU serial and VirtIO images each passed 26 boots
  with the standalone runner in `d237ee1`. `cb8bd32` adds
  `python3 -B verification/verify.py --status` to read the claim inventory.
- `check-smp-08` at `cb8bd32` passed 40 checks, failed the four-CPU
  Linux baseline and skipped that dependent Keruba pair. Both fresh
  Linux shells printed the newline before `^C` and still exited 7.
  Their 21 batch cases matched. A separate comparison in
  `smp-compare-four-cb8bd32` used the accepted four-CPU Linux baseline
  and unchanged checker at `7b4a692` from `check-smp-07`. Both new
  Keruba boots matched every byte including the original Ctrl-C order.
  This comparison leaves both failed integrated runs failed.
- Both images reproduced byte for byte in the clean `cb8bd32` checkout.
  The serial build passed 125 host tests, the network build 135. Each
  passed 26 standalone probes at both one and four CPUs. All 12 boots
  of the six-program SMP archive `37a69137a992b8b3…` passed. The serial
  and VirtIO four-CPU guests reported 137 and 136 migrations respectively.
  Every CPU handled timer returns and both kernels parked all three
  workers before reuse. The three linked SMP proof suites checked 35,
  17 and 22 obligations and rejected 57 altered versions in total.
- In `check-smp-09` at `cb8bd32`, 43 checks passed. The first one-CPU
  Linux boot omitted the Ctrl-C echo in the standard transcript. The
  reference check failed and its dependent pair was skipped. All 12
  BusyBox boots at two, three and four CPUs agreed on the 21 cases
  and terminal bytes. So did a comparison against the accepted one-CPU
  observations from `check-smp-08` and `check-smp-10`. The four-CPU stress tests passed
  all 500 immediate interrupts on each kernel and 25 consecutive Keruba
  SSH logins. Both four-CPU builds parked three workers after collecting
  three contexts. The complete run remains failed.
- `check-smp-10` at `804aaa5` passed all 29 default `--network` checks on
  one CPU. Seven review tests passed and the SMP-only test was skipped.
  Runs 08 through 10 reproduced the serial image `cbc7bf1a8090b8dc…`,
  network image `120de75520164fdc…` and archive `bf9c49191d2fae52…`.
- `check-smp-11` ran alone at `24bab6a`, after both verification runs
  finished. Of 42 checks, 40 passed. On the second three-CPU Linux boot
  the terminal returned `\r\n^Ckeruba$ ` in place of `^C\r\nkeruba$ `.
  The 21 batch cases and exit 7 agreed. The reference failed, the
  dependent pair was skipped and the reviewer rejected the run. Both
  kernels agreed on every byte at one, two and four CPUs. All 104
  standalone guest boots, the 12 SMP boots and the overlapping SSH
  sessions passed. In `smp-compare-three-24bab6a`, the same image on two
  fresh Keruba boots matched the accepted three-CPU Linux observations
  from `check-smp-09` using the same runner and archive. That independent
  comparison leaves the integrated result unchanged.
- The [standalone SMP run](../compat/results/arm64-smp-2026-12-30.json)
  `smp-24bab6a` used both images from `check-smp-10` and rebuilt the
  six-program archive. All 12 boots passed. Four-CPU serial and VirtIO
  reported 141 and 131 migrations and 11.109 and 7.874 ms of maximum
  observed overlap. Each parked three workers and retired 8,487 frames.
  Eight applicable review tests passed. The integrated-only test was
  skipped. The new review mode also refused all three failed network
  runs 08, 09 and 11.

## Integration evidence

`~/keruba-oracle/check-20261230-18` passed the 29 checks in `--network`.
The earlier observations in `eac25cf` identify the
inputs, kernels, tools and manifests. Corpus `bf9c49191d2fae52…` ran twice
per kernel. Twenty batch results and the raw serial session matched. Linux
accepted `getcpu`. Keruba preserved the sentinel and returned ENOSYS, so
the probe exited 77. Direct login `4b1ece747ec36631…`, system cpio and the
task probes each passed four boots. Four more boots of the direct login
archive agreed on the RAM metadata and proc transcript, including the
path and contents of a running shell after unlink and replacement. Both
profiles passed 26 guest probes. The serial build passed 103 host tests
and the network build passed 113. All 12 earlier checks passed including Verus,
25 direct-parent tests, 37 legacy reference tests and x86-64 boot.

SSH passed four boots with key rejection, status 37, a 139,264-byte echo,
`/dev/pts/0`, both `/sbin/dropbear` paths, status 23 and poweroff.
Overlapping logins passed on both kernels. The reviewer rejected 17
altered observations including the same wrong executable on all four SSH
boots. Both images and the serial CPIO reproduced with a different checkout
and Cargo cache.

`check-clean-fdd5b2b` passed 31 of 32 checks with `--network --stress`.
Both images reproduced byte for byte. All 25 SSH sessions passed on
one Keruba boot. Keruba matched all 500 immediate interrupts. Linux
matched 498. At indices 265 and 327 it returned `\r\n^Ckeruba$ ` instead
of `^C\r\nkeruba$ `. In `check-clean-1e978bf` Linux omitted the echo at
index 439. Both runs remain failed. The [published result](../compat/results/README.md)
in `eac25cf` is the separate standard comparison.

Failed runs remain on disk. In `-08` Linux reordered the Ctrl-C echo after
the standard 100 ms pause. In `-09` pasted input echoed a metadata marker.
The script now constructs the delimiters at runtime. In the separate
500-interrupt test Linux repeated two markers each in `-03`, `-05` and
`-12`, and repeated six and missed one echo in `-10`. Both guests passed
in `-07`. Keruba passed all 500 trials and 25 consecutive SSH logins in
both `-10` and `-12`. Queuing PL011 transmission fixed its earlier duplicate
output in the observed runs. The [comparison](../compat/m4/README.md)
continues to reject every difference.

`check-clean-8dd7eb9` exposed a race in the separate long-line check.
Linux returned 4096 bytes for a 5000-byte input without either IXOFF
byte. The test now polls for the complete record and emits a marker
before consuming it. A long single-boot experiment also caught Linux
printing its random-initialization message inside a response. Keep the
byte checks strict. After a host storage interruption the fresh
`canonical-check-20261230-02` run passed all nine cases on 25 boots per
kernel, 450 records in total.

In `check-20261230-16` Linux echoed part of a later command on the same
line as `CP_OK`. In `1e978bf` the burst preserves all 1,287 command bytes inside
one subshell. Ash reads the block before printing results. The exact
nine-line comparison and exit check passed on 15 fresh boots per kernel
in `bulk-20261230-02`. Seven altered transcripts failed the host test.

## Boundaries and next work

One to four QEMU CPUs, trusted root programs, RAM or one supported ext4
volume and coherent DMA only.
The next steps depend on the [open obligations](../verification/inventory.json).

- The [selection](../verification/selection/README.md) and
  [handoff](../verification/handoff/README.md) checks now agree on the
  identity of the winning thread and its root. The selected count is
  checked against actual VM keys. Shared exec preserves all peer keys.
  Linking the new context to its root and proving how those identities
  survive signal delivery, the full exec path and retirement remain open.
- The [worker step](../verification/exchange/README.md#returning-a-saved-frame)
  now connects the claimed packet to a response on the same cell. It
  checks the user table before entry and the idle table before release.
  The platform still needs ordering and local invalidation contracts on
  both architectures. A matching descriptor or CR3 value alone cannot
  establish that an old translation is gone.
- The memory owner can relate the MMU adapter to `PO-M4-COPY-VIEW`.
  The filesystem owner can model the parent references held by removed
  directories. Shutdown checks that all such references have drained.
