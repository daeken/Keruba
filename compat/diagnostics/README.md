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

The disk cases each use a fresh private copy of the same 16 MiB
unjournaled ext4 fixture. The last two use the
[QEMU block driver's test interface](https://github.com/qemu/qemu/blob/v9.2.1/qapi/block-core.json#L3646-L3756)
to return one I/O error on the second or third flush of this specific
fixture. Those positions depend on this workload. Keep these runs
separate from normal disk checks and throw away the affected copies.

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
