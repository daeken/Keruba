# Server scheduling measurements

This standalone fixture measures guest pipe round trips and monotonic timer
lateness on the pinned Linux 6.12.121 reference and Keruba. Run the same
journaled ext4 fixture at one and four vCPUs, on AArch64 or x86-64. The
runner takes a prebuilt network-enabled Keruba `--server-root` kernel.
Each guest gets a private writable copy of the pristine disk.

See the [initial paired results](../results/README.md#what-other-programs-wait-for)
and [the follow-up after grouping ext4 reads](../results/README.md#comparing-ext4-reads-in-groups)
for both architectures and CPU counts.

## Build and run

Use the Clang, linker and [ext4 tools](../ext4/README.md) from the
[paired fixture setup](../blocking/README.md). Use fresh output paths.

```sh
out=target/integration/threads/latency-agent
kernel=target/linux/network,disk,large-root,server-root/Image
python3 -B compat/latency/check.py build --arch aarch64 --out "$out/fixture-arm-v3"
python3 -B compat/latency/check.py run --arch aarch64 --cpus 1 \
  --disk "$out/fixture-arm-v3/root.img" --keruba "$kernel" \
  --out "$out/arm-1"
python3 -B compat/latency/check.py run --arch aarch64 --cpus 4 \
  --disk "$out/fixture-arm-v3/root.img" --keruba "$kernel" \
  --out "$out/arm-4"
```

For x86-64, use `--arch x86_64`, its built fixture and the Keruba PVH ELF.
`--linux` accepts another copy of the pinned reference image, `--qemu`
selects QEMU, and `--accel` selects KVM or TCG for x86-64. Each `run`
launches one fresh Linux boot and one fresh Keruba boot. Repeat in fresh
directories to see run-to-run variation. The default host deadline is 240
seconds per boot. `--timeout` accepts up to 600 seconds.

## Work and timing

Each phase runs eight epochs of 16 pipe round trips and 16 timer samples.
The fixed order is baseline, fsync, fork and exec, then shared mapping.
The parent measures pipe round trips with a separate echo process. A
third process measures timers independently. Every pipe request and
response carries its sequence and checked payload. The echo process
verifies all 512 exchanges and EOF. The timer process verifies one
expiration for each of its 512 one-shot timers. The parent verifies all
worker and child statuses before recording results.

| Phase | Load during each epoch |
| --- | --- |
| `baseline` | The parent, echo and timer processes run without a load worker. |
| `fsync` | A worker writes a distinct 2 MiB extent and acknowledges readiness. The epoch then releases that worker into one `fsync`. |
| `fork_exec` | A worker forks and execs the static fixture four times, waiting in order for each distinct expected child status. |
| `shared` | A worker writes a distinct 1 MiB shared file mapping, calls `msync(MS_SYNC)`, and unmaps it. |

The parent waits for the worker's readiness and epoch preparation. The
timer process acknowledges that its first timerfd is armed before the
parent releases the worker. The worker stamps the operation's start and
end, and the parent collects its count and byte receipt. The host checks
that each operation lies between release and collection and requires at
least one sample to intersect work in each loaded phase. It counts
overlapping epochs, pipe intervals and timer intervals separately, and
counts timer intersections that occur after registration has completed.
The fixture uses at most five live processes, eight `fsync` operations over
16 MiB, 32 child execs and eight 1 MiB shared mapping writes. The disk is
64 MiB and the serial capture limit is 1 MiB.

A pipe round trip runs from just before the request write through reading
its reply. The parent paces requests with a two-millisecond sleep outside
that interval. Independently, the timer process schedules a one-shot
absolute `CLOCK_MONOTONIC` timerfd two milliseconds ahead, records when
registration completes, then reads its expiration. Timer lateness is the
observed wake time minus the requested deadline. The output reports p50,
p99 and max in integer nanoseconds from the guest monotonic clock.
Percentiles take the nearest rank
`ceil(sample_count × percentile / 100)` in the ascending sample list.
The per-boot report includes all samples in each phase. The manifest
includes the summaries and overlap subsets. A metric's overlap summary
is null when its intervals never intersect work.

The original `LATENCY v1` protocol used one sampler that armed a sleep
after receiving each pipe reply. It remains readable as `serial-nanosleep`.
A long pipe reply could delay arming until after the workload finished.
The independent `LATENCY v3` protocol is recorded as `independent-timerfd`.

## Evidence and limits

`manifest.json` records the architecture, configured CPU count, QEMU
version, input hashes, outcomes and summaries. Each guest directory
contains its complete timestamp records, raw serial capture, QEMU stderr,
and disk copy. The fixture syncs and remounts the root read-only before
emitting the contiguous report and powering off. The host requires a clean shutdown, runs `e2fsck -fn`
and uses read-only `debugfs` to check every persisted byte in both files
against the expected per-epoch and per-page patterns. Missing work, extra
records, kernel diagnostics, timeout, or a persistence difference fails
the observation. Timing values have no pass threshold.

These durations include guest clock and syscall costs, virtual device
behavior and host scheduling. The work interval brackets an operation in
userspace and can include scheduling delays around the syscall. An intersection
shows overlapping elapsed intervals. The host can still schedule vCPUs
serially, and the `fsync` may have less work to do if dirty pages were
flushed before it was called. Use the same accelerator, CPU count, local
storage and launch settings when comparing runs. Small overlap subsets,
fixed phase order and cache state can shift the tail measurements. To collect CPU 0
service time, worker wait, retries and outstanding tickets, run a separate
pair with a [diagnostic image](../diagnostics/README.md). The Linux
control is unchanged. The extra sampling work affects Keruba timings.
Keep these measurements separate from the standard runs.

```sh
kernel=$(bash scripts/linux_build.sh --network --server-root --diagnostics)
python3 -B compat/latency/check.py run --arch aarch64 --cpus 4 \
  --disk "$out/fixture-arm-v3/root.img" --keruba "$kernel" \
  --out "$out/arm-4-counters" --diagnostics
```

Run host-only parser, timing and data validation tests locally.

```sh
python3 -B -m unittest discover -s compat/latency -p 'test_*.py'
```
