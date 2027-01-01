# Thread compatibility

The 31 native suites cover 164 cases on glibc. This page describes the
first 13. The others check [cancellation and robust mutexes](../thread-exit/README.md),
[synchronization](../thread-sync/README.md), [process and signal behavior](../thread-process/README.md),
[direct futex requeue and shared memfd operations](../thread-requeue/README.md),
[per-thread procfs views](../thread-proc/README.md),
[I/O priorities](../thread-ioprio/README.md),
[CPU clocks and preemption](../thread-cpu/README.md),
[affinity and migration](../thread-affinity/README.md),
[process limits across thread exit and exec](../thread-limits/README.md),
[when pipes close across thread exit and exec](../thread-release/README.md),
[private descriptor tables](../thread-files/README.md),
[when a thread ID gets cleared](../thread-tid/README.md),
[waitable children in a shared address space](../thread-vm/README.md),
[which locks change on exit or exec](../thread-robust/README.md),
[private wakes on protected pages](../thread-wake/README.md),
[failed exec while a sibling is waiting](../thread-failed/README.md),
[futex waits interrupted by signals](../thread-interrupt/README.md),
[timeout argument order](../thread-arguments/README.md),
[shared descriptor tables across processes](../thread-fdshare/README.md),
[POSIX byte-range locks](../thread-locks/README.md),
[waitable clone3 children](../thread-clone3/README.md),
[glibc fork callbacks](../thread-atfork/README.md),
[a full table during fork](../thread-capacity/README.md),
[per-thread nice values](../thread-nice/README.md),
[normal scheduling policy](../thread-policy/README.md),
[process CPU timers](../thread-itimer/README.md),
[synchronous signals after mprotect](../thread-fault/README.md),
[per-thread rounding across migration and signal delivery](../thread-fenv/README.md),
[futex word updates with two wake queues](../thread-wake-op/README.md)
and [typed futex waits, wakes and requeue](../thread-futex2/README.md).
Each has a separate [paired boot record](../results/README.md#threads-on-ubuntu).
Replay all 31 archives from the repository root with Python 3.11 or newer.

```sh
for suite in native exit sync process requeue procfs ioprio cpu affinity limits release files tid vm robust wake failed interrupt arguments fdshare locks clone3 atfork capacity nice policy itimer fault fenv wake-op futex2; do
    python3 -B compat/threads/record.py review --suite "$suite" || exit 1
done
```

The [first native record](../results/threads-20261231/native.json) covers
13 cases on Ubuntu Base 26.04.1. Linux 6.12.121 and Keruba at
`cdfbd2d` passed all 13 on each architecture at one and four CPUs.
All four-CPU Keruba runs parked three workers with no outstanding
contexts. Siblings share memory and can run on different CPUs over time.
That build ran one thread per address space at a time. A separate
[paired-entry comparison](../thread-pair/README.md) measures two
siblings running together before this mode was enabled for Server.

Replay the eight stored boots without booting a VM.

```sh
python3 -B compat/threads/record.py review
```

The record pins the input hashes, machine arguments, numbered payloads
and shutdown checks. The eight console transcripts and eight empty QEMU
stderr streams are in [native](../results/threads-20261231/native/).
Only the Linux build account in the version banner was redacted. The
manifest records both original and retained hashes. The x86 Linux image
hash was matched to the pinned reference using the launch record. Supply
`--x86-linux /path/to/bzImage` to `record.py capture` to check the
image bytes as well. This archive describes one revision. Use the
commands below for a new build.

## Run the thread gate

[The runner](gate.py) compares a single Server kernel with Linux
6.12.121 at **one and four CPUs on the same architecture**. Run it once
on AArch64 TCG and once on x86-64 KVM. It runs all 31 glibc suites
and [Alpine musl](../alpine/threads/README.md). On Ubuntu Server it
checks Python threads, a threaded SQLite service, [service recovery](../ubuntu/service.md),
[SQLite recovery after a worker exits the process](#recover-a-sqlite-log-after-the-writer-exits)
and two starts of [systemd-tmpfiles-clean](../ubuntu/cleanup_check.py).
Each complete run boots **128 native and 32 Server guests per architecture**.
The two services that write application data and the SQLite recovery
test each reboot their private disks under the opposite kernel.

Since version 6 the runner asks systemd to [mask the scheduled firmware
refresh](../ubuntu/service.md#offline-thread-comparisons) for these
offline Server boots on both kernels. It checks the timer state inside
each guest, including the reboots. Versions 3 through 5 ran with the
usual timer settings and their saved reports must match that setup.

1. [Build the 32 fixtures](fixtures.md) and transfer them to the
   QEMU host. Leave the originals read-only.
2. Retain a [paired Ubuntu Server cloud run](../ubuntu/cloud.md) including
   its pristine disk, exact Linux image and QEMU executable. Use those
   same inputs for the native comparisons.
3. Finish building the standard `--network --server-root` kernel for
   the chosen ABI. Use a fresh filename. On the **build host**, save
   the first field from `shasum -a 256 "$KERNEL"` as `KERNEL_SHA256`.
   Pass that value to the QEMU host along with the image. The optional
   pin catches an old copy before the first boot. Set the input paths
   in the command to the selected files and directories.
   Choose a new output directory with space for 32 private Server disks.
   Arm hosts can [select a local read-only filesystem checker](../ubuntu/cloud.md#try-the-console)
   for these images with `KERUBA_UBUNTU_FSCK=native`.

```sh
arch=aarch64  # or x86_64
out="target/integration/thread-gate-$arch/run"
set -- "$arch" "$out" --kernel "$KERNEL" --kernel-sha256 "$KERNEL_SHA256" \
    --linux "$LINUX" --qemu "$QEMU" \
    --fixtures "$FIXTURES" --cloud-run "$CLOUD_RUN"
python3 -B compat/threads/gate.py "$@"
python3 -B compat/threads/gate.py "$@" --review --report "$out.json"
```

Use `--part native` and `--part server` separately with the same output
directory to split the work. The complete review reads both parts. It
requires the same pair of kernel hashes, the same QEMU and the requested
CPU count in every launch. It checks native case order, output and
shutdown, then repeats the Server console and offline disk inspections.
A fresh report path is required. Failed boots leave their artifacts
in place for diagnosis. After an interruption, `--resume` checks every
existing capture in the selected parts before launching any missing
native boots or Server workloads. It refuses incomplete and failed
directories. Preserve those separately before starting a new attempt.
The final review checks all results again. The archived native records
above can still be replayed on a host without the VM fixtures.

### Recording build provenance

To identify which build produced a report, generate a record alongside
the standard Server image on the build host.

```sh
mkdir -p target/thread-build
KERNEL=$(bash scripts/linux_build.sh --network --server-root \
    --provenance target/thread-build/kernel.json)
```

Add `--x86_64` for an x86-64 build. Give each build a fresh record path.
The script uses a fresh Cargo target directory for these builds and
checks for tracked changes and untracked build inputs before and after
compilation. Untracked notes and test output can stay in the checkout.
Use a checkout outside other Cargo projects. The builder uses the
checkout's Cargo configuration and refuses external compiler, target
and release profile overrides. Builds without `--provenance` also work
from a source archive.

Transfer the JSON with the kernel. Pass `--kernel-provenance /path/to/kernel.json`
to the gate to check the architecture and kernel SHA-256 before any boots
and to embed the record in the complete report. The record can also be
supplied during review of existing captures. To require the record,
run `python3 -B compat/threads/summary.py --require-provenance "$out.json"`.

The record identifies the build host's Git commit and tree, target,
release recipe, Cargo and Rust versions, and bundled linker and Arm
image converter hashes. Summary validation checks its structure and
binding to the reported kernel. The record assumes a trusted build host,
toolchain and local crate cache. To reproduce the image, build it
independently and compare the digest.

### Checking a saved report

Run `python3 -B compat/threads/summary.py "$out.json"` on a host
without the VM artifacts. This checks the list of cases, Linux image,
matching kernel and QEMU identities, guest program hashes, CPU counters,
workload observations and disk handoffs. It recomputes the service
journal digest from the saved readings and expected sequence of events.
It checks the format and totals of each recorded filesystem check.

The summary checker can detect inconsistencies within the report.
Use `gate.py --review` on the original captures to independently read
the disks, rerun e2fsck and compare the complete serial and input streams.
Version 3 reports have 32 native boots and 32 Server boots. Version 4
adds four native boots for the CPU clock probe. Version 5 adds another
four for thread affinity. Version 6 adds four for process limits.
Version 7 adds four for descriptor release. Version 8 adds four for
private file tables through `unshare` and `clone`. Version 9 adds four for
thread ID cleanup. Version 10 adds four for waitable shared-memory
children. Version 11 adds four for robust lists at exit and exec.
Version 12 adds four for private wakes on protected pages. It also
checks for new console warnings in the Python boots, which brings all
five Server workloads under the same warning policy. Version 13 adds
four boots each for failed exec and interrupted futex waits. Version 14
adds four boots for futex time arguments. Version 15 adds eight for
sharing a descriptor table across processes and checking lock ownership.
Version 16 adds four boots for waitable `clone3` children and glibc spawn.
Version 17 adds four boots for `pthread_atfork` with live peers.
Version 18 adds four boots for pidfd allocation at the descriptor limit.
Version 19 adds four boots for thread niceness and inheritance.
Version 20 adds four boots for scheduling queries and explicit thread creation.
Version 21 adds four boots for virtual and profiling interval timers.
Version 22 adds four boots for fault codes on shared mappings.
Version 23 adds four boots for floating-point state and four for
`FUTEX_WAKE_OP`. Regenerate the fixtures to add `fenv.img` and
`wake-op.img` when upgrading from version 22.
Version 24 adds four boots of [six single-word futex cases](../thread-futex2/README.md)
and requires `futex2.img`.
The current gate also requires both [protected requeue cases](../thread-wake/README.md#requeue-and-cpu-placement)
to verify that the caller and waiter share CPU 0. Rebuild `wake.img` if
your fixtures predate this check. Use the matching
harness revision to replay older raw guest directories. The summary
checker continues to check each version's own case list, warning fields
and firmware timer setting.

### Checking shutdown

The glibc and musl guests use BusyBox init. After the tests finish,
init forks a child to run `poweroff -f`. PID 1 can still be running on
another CPU when that child asks the kernel to stop. The kernel counts
outstanding entries **before** collecting them. Each CPU that returns
one during shutdown reports its `drained_tid`. The final park record comes
after collection.

Since version 3 the gate records the CPU counters for each four-CPU Keruba
native boot. It accepts a nonzero count only for a single identified
return of TID 1. Missing identities, duplicate returns, other TIDs,
wrong CPU counts and incomplete parking fail review. Historical
pthread archives and programs where init itself joins and exits still
require zero outstanding entries.

The [Arm shutdown record](../results/thread-stop-20261231/manifest.json)
includes the original rejection on four CPUs at ca2ee8d and a clean
repeat with the same kernel. All five process cases passed in both.
The first capture cannot identify the thread. A separate instrumented
run saw PID 1 return from CPU 1 while PID 121 requested poweroff. Of
three fresh runs at 665d0d2, the third collected TID 1 there. All three parked every worker.
Replay the six retained transcripts with
`python3 -B -m unittest compat.threads.test_gate.StopEvidenceTests`.

## Native pthread probe

Build the amd64 and arm64 executables using the cached Debian Bookworm
GCC 12 and glibc 2.36 inputs already pinned in [compat/ltp](../ltp/README.md).

```sh
python3 -B compat/threads/build.py
```

The builder uses the pinned native Docker image for each architecture
and verifies the corresponding `amd64.sha256` or `arm64.sha256` package
list before extracting a temporary compiler sysroot. The containers run
offline in RAM, and the build does not execute the probes. Use
`--toolchains DIR` if the existing `amd64-debs` and `arm64-debs`
directories are elsewhere. Pass `amd64` or `arm64` to build just one
architecture.

The default outputs are `target/integration/threads/pthread-amd64` and
`target/integration/threads/pthread-arm64`. They are dynamic PIE executables
that use the Ubuntu guest's loader and glibc. The build prints each
binary's SHA-256 and native ELF interpreter.

## Run the Ubuntu Base comparison

Build the [Ubuntu Base inputs](../ubuntu/README.md) and the pinned BusyBox
for the guest architecture, then create one 256 MiB disk. The example uses
Arm. Run the x86-64 variant on a host with KVM and use `x86_64` in place
of `aarch64`, `--x86_64` on the kernel build, and the matching Linux
bzImage. The built disk can be copied to the QEMU host.

```sh
out=target/integration/threads/arm-run
python3 -B compat/threads/base.py create aarch64 "$out/input"
kernel=$(bash scripts/linux_build.sh --network --server-root)
for n in 1 4; do
    python3 -B compat/threads/base.py run aarch64 linux "$out/input/root.img" "$out/linux-$n" --cpus "$n"
    python3 -B compat/threads/base.py run aarch64 keruba "$out/input/root.img" "$out/keruba-$n" --cpus "$n" --kernel "$kernel"
done
```

Each boot takes a private copy of the disk, runs each case in its own
process, and keeps the launch arguments, input hashes, status, raw console
and QEMU stderr in a new directory. Use `--cases 01 04` to isolate cases
and `--timeout` to bound a boot. The fixture waits one second for serial
output to drain before powering off.

## Ubuntu Server Python

The separate [compression comparison](../thread-compression/README.md)
checks for simultaneous user-mode execution during two Python zlib
calls. It matches both worker IDs, affinity masks and work intervals to
a measured kernel sample and requires a one-CPU control with zero pairs.

The [Python workload](python_guest.py) uses the installed interpreter on
the [Ubuntu Server cloud root](../ubuntu/cloud.md). It checks a timed join
and shared list, then runs eight batches of four workers. Each batch has
five simultaneous live native TIDs including the main thread. Each worker
gets a private thread-local value and a CPU affinity mask. The workload
checks timeout behavior, waits for the native thread count to return to
one and compares thread and process CPU usage. The host checks that the
work ran between the console markers and the interpreter exited with zero.

Start with a completed paired `cloud_check.py` directory from the same
host and architecture. For [x86-64](../x86_64/ubuntu/README.md), use its
KVM cloud run and add `--x86_64` to the kernel build command.

```sh
kernel=$(bash scripts/linux_build.sh --network --server-root)
for n in 1 4; do
    out="target/ubuntu-threads-$n"
    python3 -B compat/threads/check.py "$out" --cloud-run target/ubuntu-server-check --kernel "$kernel" --cpus "$n"
    python3 -B compat/threads/check.py "$out" --cloud-run target/ubuntu-server-check --cpus "$n" --review
done
```

Each pair uses private copies of the pristine root. The runner keeps the
candidate kernel, VM arguments, serial input and output, shutdown states,
disk hashes and offline filesystem checks. Review revalidates these
files. The [published summaries](../results/threads-20261231/python.json)
record the eight reviewed boots at the same kernel revision as the
native tests. The full Server disks and consoles stay on the test hosts.

### Measure resources on Ubuntu Server

[The resource runner](server_measure.py) uses four fresh copies of the
same pristine root for one architecture and CPU count. Linux and the
standard Keruba image run the full Python thread workload. The diagnostic
Keruba image boots twice. The control loads the same Python source and
checks for one native thread. The workload boot runs all eight batches.
Every boot uses the usual cloud console and checks that the firmware
refresh timer is masked and inactive.

Build the standard and diagnostic Server images from the same source on
the build host. For x86-64 add `--x86_64` to both builds and use the KVM
cloud run. Keep the diagnostic image's adjacent `.diagnostics.json` file.
Provide space for four private disk copies per CPU count.

```sh
standard=$(bash scripts/linux_build.sh --network --server-root)
diagnostic=$(bash scripts/linux_build.sh --network --server-root --diagnostics)
for n in 1 4; do
    out="target/ubuntu-thread-resources-$n"
    python3 -B compat/threads/server_measure.py "$out" --cloud-run "$CLOUD_RUN" --cpus "$n" \
        --kernel "$standard" --diagnostic "$diagnostic" || exit 1
    python3 -B compat/threads/server_measure.py "$out" --cloud-run "$CLOUD_RUN" --cpus "$n" \
        --review || exit 1
done
```

The runner keeps the kernel hashes, launch arguments, console traffic,
filesystem check, worker shutdown counters and bounded diagnostic records.
Review uses the retained kernels and layout with the original cloud run.
It reconstructs each invocation, checks the captured result and reruns
the offline filesystem inspections without booting a VM. The diagnostic
boots must finish without a recorded limit error, device timeout or
failed writeback. Only PID 1's final reboot call may still be active.

The two diagnostic runs record initial, sampled peak and final live
occupancy and capacity for each pool. The final live sample is taken after
worker returns and before task teardown. The report also gives signed
workload-minus-control differences for every pool sample. These counters
cover the whole boot, including systemd and the console, and scheduling
can change the counts between runs. A pool peak can miss an allocation
that ended between samples. Use these measurements alongside the ordinary
thread comparison. The [diagnostic reader](../diagnostics/README.md)
reads only its declared record after QEMU exits and removes the
temporary RAM backing.

Run the host tests and replay the [16-boot result](../results/README.md#ubuntu-server-thread-resources)
with `python3 -B -m unittest compat.threads.test_server_measure`.

## Threaded SQLite service

[The systemd service](pool_guest.py) runs three batches of four Python
workers. They open separate SQLite connections to one database in
write-ahead logging mode. Each worker gets a turn inserting one row.
While it owns the write transaction, another worker must see
`SQLITE_BUSY` immediately. Three readers keep their old snapshots
through the commit. After ending those transactions, all four connections
must see the new row. The next writer retries on the same connection.

Each batch starts with five live threads including the parent. After
joining, the service checks for a single thread in `/proc/self/status`,
a return to its original descriptor set and a successful WAL checkpoint.
A separate reader checks all 12 rows and runs SQLite's integrity check.
The [runner](pool.py) validates the five journal messages, then boots a
copy of each powered-off disk under the other kernel. It checks the
previous boot's messages, all rows and the integrity result again.
Each disk must pass an offline filesystem check. This exercises concurrent
transactions with controlled scheduling and clean shutdowns. The first
comparison ran on a build where threads in the same address space took
turns. The current Server kernel enables
[paired execution](../../docs/smp.md#paired-user-entry).

The [first 16 boots](../results/ubuntu-thread-pool-20261231.json) passed
on both architectures at one and four CPUs. This record uses the kernel
at `09fd064` and the later guest workload at `9c61b34`. No new console
warnings appeared relative to each kernel's cloud baseline. Differences
between the kernels remain visible in the record.

Use the same paired cloud run as above. Allow room for four disk copies
per CPU count, and keep the raw results for review.

```sh
kernel=$(bash scripts/linux_build.sh --network --server-root)
for n in 1 4; do
    out="target/ubuntu-thread-pool-$n"
    python3 -B compat/threads/pool.py "$out" --cloud-run target/ubuntu-server-check --kernel "$kernel" --cpus "$n"
    python3 -B compat/threads/pool.py "$out" --cloud-run target/ubuntu-server-check --cpus "$n" --review
done
```

## Repeat 64 batches in one service

The [longer comparison](steady.md) keeps the same Python process
alive while it creates and joins 256 workers, four at a time. It
checks descriptor numbers, live threads and resident memory in each
batch. Linux and Keruba each have to read the other's data and
journal on the next boot. The [saved results](../results/thread-steady-20270101/README.md)
include the first four RAM-backed boots and 32 disk-backed boots
with and without QEMU disk timing. [In 16 further boots](../results/thread-steady-20270101/interval.md)
we counted reads, writes and flushes while systemd waited for the
service. These tests run separately from the 320-boot comparison.

## Recover a SQLite log after the writer exits

[This separate comparison](wal_exit.py) exercises process exit with live
threads. Its [guest](wal_exit_guest.py) first writes an empty schema to
the main database. One worker holds a read transaction. A second worker
commits four rows, starts a larger transaction and checks that its pending
pages have spilled into the write-ahead log. While the main thread waits
in `join`, the writer calls `os._exit(23)` with both connections open.

The parent checks the process status, both sidecars and an independent
copy of the main file. The copy must have zero rows. The guest shuts
down cleanly, leaving the original SQLite files for the other kernel.
Recovery must find the four committed payloads and none of the 32
pending rows. A fifth insert, truncating checkpoint and immutable reopen
must yield all five rows with a clean integrity check. Both kernels
produce a disk and recover the other's disk.

[All 16 paired boots](../results/ubuntu-wal-exit-20261231.json) passed at
`db45c7e` on Arm and x86-64 with one and four CPUs. The first x86-64
four-CPU Linux attempt also produced the log successfully. The reviewer
stopped because a terminal wrap split an echoed command that included
an error message in the Python source. The record keeps that attempt
separate. A fresh run with the same input bytes passed both handoffs.
The [echo check](../ubuntu/service_check.py) recognizes only the matching
transferred command at the terminal margin.

This covers abrupt **process exit**. It assumes successful filesystem
shutdown and says nothing about durability on power loss. As in the pool
check, use a private Ubuntu Server cloud comparison on each architecture.

```sh
for n in 1 4; do
    out="target/ubuntu-wal-exit-$n"
    set -- "$out" --cloud-run "$CLOUD_RUN" --kernel "$KERNEL" --cpus "$n"
    python3 -B compat/threads/wal_exit.py "$@" || exit 1
    python3 -B compat/threads/wal_exit.py "$@" --review || exit 1
done
```

The guest and capture tests can also run without a VM.

```sh
python3 -B -m unittest compat.threads.test_wal_exit_guest compat.threads.test_wal_exit
```

## Running one native case by hand

For the [Ubuntu cloud console](../ubuntu/cloud.md), put the matching
executable in an executable guest directory such as `/run`. A serial
runner can send base64 in separate short commands, decode it to the
guest file, and check the binary SHA-256 before invocation. This keeps
the pristine cloud disk pinned. Run each case in a fresh process and
apply a runner timeout to each case. Cases 02 and 10 use a writable
temporary directory and `/proc/self/exe`, respectively.

```sh
/run/keruba-pthread --list
TMPDIR=/run /run/keruba-pthread 01
```

| Case | Check |
| --- | --- |
| 01 `identity-tls` | Shared PID, distinct native TID, live `pthread_self` identity, initial and isolated compiler TLS |
| 02 `shared-fd` | Descriptor close and duplication, shared offset, visible descriptor flags |
| 03 `mutex` | Contended trylock, ownership handoff, protected memory |
| 04 `condition-wake` | Wait and signal in both directions under the associated mutex |
| 05 `condition-timeout` | Monotonic timeout and reacquired error-checking mutex |
| 06 `thread-signal` | SIGUSR1 to the child with the leader blocking that signal |
| 07 `thread-exit` | Explicit `pthread_exit`, cleanup, thread-key destructor and join result |
| 08 `join-wake` | Busy tryjoin, timed-out join on a held child, completion after release |
| 09 `repeat` | 128 creates and joins in groups of four live workers with distinct TIDs and fresh compiler TLS |
| 10 `worker-exec` | Exec from a nonleader, original process PID, a new leader TID equal to that PID and fresh TLS |
| 11 `worker-exit-group` | A live leader and worker exit as a group and the waiting parent receives status 61 |
| 12 `leader-exit` | A worker joins the thread that called `pthread_exit`, keeps the process identity, then exits last |
| 13 `worker-fork` | A child forked by a live worker has its own leader TID and the parent process PID, and the parent leader reaps status 62 |

Each child uses a 128 KiB stack. Each selected case emits `KERUBA-PTHREAD
NN BEGIN name`, numbered `STEP` markers, and `KERUBA-PTHREAD NN PASS
name` on exit status zero. Failures include the case number, source
line, error number and failed operation.
