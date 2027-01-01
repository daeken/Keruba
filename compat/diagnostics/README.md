# Reading the last kernel operations after a test boot

When a test stops making progress, the serial console can be waiting for
the very call you want to inspect. An optional diagnostic build publishes
a small record in the kernel's own memory. The test host saves that record
as `diagnostics.json` when its QEMU process exits, including on a host
timeout. Ordinary images have neither this record nor its sampling work.

## Run the five checks

Use a trusted disposable test VM, a fresh output path, the
[paired fixture tools](../blocking/README.md) and the
[ext4 tools](../ext4/README.md).

```sh
out=target/integration/diagnostic-example
ram=$(bash scripts/linux_build.sh --diagnostics)
server=$(bash scripts/linux_build.sh --network --server-root --diagnostics)
python3 -B compat/diagnostics/build.py --arch aarch64 --out "$out/fixtures"
for n in 1 4; do
  python3 -B compat/diagnostics/check.py --arch aarch64 --cpus "$n" \
    --kernel "$ram" --server "$server" --fixtures "$out/fixtures" \
    --out "$out/arm-$n"
done
```

For x86-64, add `--x86_64` to both builds, change both architecture
arguments to `x86_64`, and use new paths. Select the appropriate
`--accel kvm` or `--accel tcg` on the check. When moving an image keep
its adjacent `.diagnostics.json` layout file with it. Run the host tests
with `python3 -B -m unittest discover -s compat/diagnostics`.

The checks classify each boot using the record alone. They then check
the expected outcome against the guest's independent serial markers,
QEMU status and stderr. A clean poweroff line alone cannot establish
that the last disk flush succeeded.

| Test | Expected observation |
| --- | --- |
| Descriptor limit | Reach 64 descriptors, observe one `EMFILE` with the call ID, close the extras and recover to three. |
| Blocked read | Keep a writer open on an empty pipe. After the deliberate host timeout the live read still has its original ID and wait reason. |
| Shared write | Dirty the ends of a mapped page and unmap it. After shutdown require clean `e2fsck -fn` and check all 4,096 bytes with `debugfs`. |
| Deferred failure | Fail the flush during the last unmap once. Preserve the first writeback error and its call ID even though `munmap` returned success. Require the shutdown error. |
| Shutdown failure | Fail only the last flush once. Require the device error and the shutdown error, with no earlier deferred error. |

Version 2 records the terminal line for each completed run. A normal
shutdown ends with one `Keruba power down`. After an injected flush error,
the last line must report errno 5 and require an offline check. No clean
poweroff marker may appear. The deferred case must also name shared
writeback. The deliberately blocked read has no shutdown marker.

The disk cases each use a fresh private copy of the same 16 MiB
unjournaled ext4 fixture. The last two use the
[QEMU block driver's test interface](https://github.com/qemu/qemu/blob/v9.2.1/qapi/block-core.json#L3646-L3756)
to return one I/O error on the second or third flush of this specific
fixture. Those positions depend on this workload. Keep these runs
separate from normal disk checks and throw away the affected copies.

## Reclaiming resources after thread batches

The [musl probe](reclaim.c) runs as PID 1 on the small kernel. It
reads one byte from `/cycles`. The same executable and loader run
zero, one or 32 batches. The host rebuilds all three initramfs byte
streams from the saved executables to check that only that byte
differs.

Each batch forks and reaps one child that writes to a shared page.
Four new pthreads then use two pipes. No worker can finish until the
parent has heard from all four. Each worker checks its TLS, writes
one distinct word and returns its argument. The parent joins every
worker, checks the words and its own TLS, closes both pipes and
unmaps the page.

PID 1 reads the console settings, writes all five result lines at once
and uses `tcsetattr(TCSADRAIN)` with the same settings to wait for the
terminal before poweroff. [Two rejected Linux controls](../results/thread-reclamation-b5a1833/rejected-linux.json)
illustrate why the protocol stays together. The checker rejects a timer
message between markers or an incomplete report even after a clean
poweroff. The older runs used the earlier probe in their named revisions.

Linux, standard Keruba and diagnostic Keruba boot each input with one
and four CPUs. That makes 18 boots per architecture. The host checks
the exit status, serial stream, CPU count, case results and poweroff.
Only the diagnostic build supplies pool measurements. Every batch
run on four CPUs must use a worker CPU. The zero-batch control can
finish entirely on CPU 0. All three workers still have to park.

The last live measurement must agree with the zero-batch control in
all ten pools. In particular the parent may retain memory it acquired
during libc startup. The test also checks that all five tasks were
present together, two pipes and one shared page were in use, every
worker ticket returned and only PID 1's poweroff was still executing.
All guest calls except that final one must have returned. This is a
test of observed use at the end of each run. It does not bound
temporary allocations between samples.

Use the [cached musl inputs](../alpine/threads/README.md#build-from-the-offline-cache)
and [pinned Linux image](../blocking/README.md). Run from the repository
root with a fresh output path.

```sh
arch=aarch64
out="target/integration/reclaim-$arch"
standard=$(bash scripts/linux_build.sh)
diagnostic=$(bash scripts/linux_build.sh --diagnostics)
python3 -B compat/diagnostics/reclaim.py build --arch "$arch" --out "$out/build"
for mode in run review; do
  python3 -B compat/diagnostics/reclaim.py "$mode" --arch "$arch" \
      --kernel "$standard" --diagnostic "$diagnostic" \
      --fixtures "$out/build" --out "$out/boots" || exit 1
done
```

For x86-64 set `arch=x86_64` and pass `--x86_64` to both kernel builds.
Use a KVM-capable host and pass `--linux` and `--qemu` if needed. If
building elsewhere copy the kernels, diagnostic layout sidecar and
the fixture's `build.json`, `musl-thread`, `musl.so` and three CPIO
files. Keep the original paths on the QEMU host for replay. Review
loads the saved launches, raw consoles, exit statuses and diagnostic
records, then regenerates and compares the summary without booting.

The [archived results](../results/README.md#thread-resource-use) record
the input and log hashes, case results, CPU counters, and initial, peak
and last occupancy. The compact tests check their arithmetic and reject
altered reports. A full review also needs the local capture directories.

The `4da7c1d` ([Arm](../results/thread-reclamation-4da7c1d/aarch64.json),
[x86-64](../results/thread-reclamation-4da7c1d/x86_64.json)) and `5858c7a`
([Arm](../results/thread-reclamation-5858c7a/aarch64.json),
[x86-64](../results/thread-reclamation-5858c7a/x86_64.json)) runs passed
72 boots and independent review of their raw captures. Arm used TCG
with QEMU 11.1.4 built natively on Linux and a relative library search
path. x86-64 used the same KVM launcher as the preceding run. The
Linux images and all workload fixture hashes matched the preceding run.

The initial and final counts stayed at one process, task, address space
and descriptor table, three descriptors in the current table, three
open file descriptions, and zero pipes, shared backing pages and waits.
Private frames went from 301 to 303 on Arm and from 302 to 304 on
x86-64 in the zero-, one- and 32-batch boots. All 24 diagnostic boots
recorded zero resource-limit errors.

We repeated the tests after changes to shared exec, robust mutex cleanup,
futex restart and the worker handoff. All 144 boots passed, including
replay of the raw logs.
The twelve diagnostic boots per revision matched the same control
counts in all ten pools and recorded no resource-limit errors.

| Kernel | Arm | x86-64 |
| --- | --- | --- |
| Shared exec at `e025172` | [18 boots](../results/thread-reclamation-e025172/aarch64.json) | [18 boots](../results/thread-reclamation-e025172/x86_64.json) |
| Robust list at `51754dc` | [18 boots](../results/thread-reclamation-51754dc/aarch64.json) | [18 boots](../results/thread-reclamation-51754dc/x86_64.json) |
| Futex restart at `6760b70` | [18 boots](../results/thread-reclamation-6760b70/aarch64.json) | [18 boots](../results/thread-reclamation-6760b70/x86_64.json) |
| Worker handoff at `e7c85ad` | [18 boots](../results/thread-reclamation-e7c85ad/aarch64.json) | [18 boots](../results/thread-reclamation-e7c85ad/x86_64.json) |

## What the record means

* CPU 0 assigns a call ID on dispatch. Retries update its active row
  in place. The last 1,024 events record task slot, TID, principal,
  CPU, native syscall number, decoded operation, wait class, time,
  retries and errno. No argument data, user buffers or successful
  return values are recorded. Signal and exit paths can close a wait
  outside normal dispatch. Poweroff can leave the reboot call active.
* Service time sums dispatch attempts, including time waiting for
  synchronous I/O. The largest attempt has its own operation and ID.
  Waiting between attempts counts toward elapsed time. A worker ticket
  records the address-space generation, principal, issue, return and
  collection times. Outstanding tickets count dispatched work. The
  collection lag measures time from a worker's release until CPU 0
  takes the result. These intervals can overlap.
* New images record the initial occupancy of ten pools before PID 1
  enters userspace. These include processes, tasks, descriptor tables,
  waits, private frames and shared backing pages. On shutdown CPU 0
  takes a final sample after the workers return and before it releases
  any remaining tasks. The reader keeps this sample in `last` so that
  shutdown cleanup cannot hide a leak during the workload.
* `pool_stage` advances from `initial` to `before-drain`, then to
  `drained` after the task, description, filesystem and memory
  assertions pass. Check the separate `state` and disk results too.
  A failed flush can leave no live tasks. Older records lack this
  stage and the initial counts. The reader leaves those fields absent.
* Pool counts are samples at syscall boundaries. The descriptor count
  is for the current table. Description and pipe scans are limited to
  selected operations. Peaks can miss short allocations within a call.
  Device requests, bytes, time and errors cover the whole boot.
  The panic flag can be set independently on any CPU.
* The sequence number commits a history row. A forced stop may catch
  the oldest row being replaced. The decoder marks that gap as
  incomplete. Counters and active rows need not describe the same
  instant during a forced stop.

The [build](../../scripts/linux_build.sh) derives the location and size
of the 136,192-byte object from its ELF symbol. The
[reader](../../scripts/linux_diagnostics.py) validates the kernel hash,
layout and standard 512 MiB machine. It uses a private temporary file
with mode 0600 for this VM's RAM. After reaping QEMU it reads only the
declared record and removes the temporary backing file. A hard kill of
the host runner can bypass cleanup. Treat any leftover `private-ram-*`
directory as private guest data. Never publish it.

Use `python3 -B scripts/linux_diagnostics.py run --timeout 60 OUT -- QEMU ...`
for a foreground noninteractive test with the usual `-kernel`,
`-machine` and `-m 512M` options. The
[latency runner](../latency/README.md) also accepts `--diagnostics`.

## Delaying a disk reply at mount

The [mount test](../results/thread-mount-rejected-20270101/delay/README.md)
uses unmodified Keruba images and private Ubuntu Server disks. A local
test device finishes a single host write or flush, waits, then returns
the reply. The test checks both early mount refusals and completed
workloads. It records operation times separately from delays, old and
new disk hashes and the guest console. It does not need a diagnostic
kernel or a network connection.
