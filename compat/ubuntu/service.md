# Repeated systemd services on Ubuntu Server

The [first record](../results/ubuntu-service-20261231.json) covers 16
boots of the Ubuntu Server cloud root. For each architecture at one and
four CPUs, Linux and Keruba each started five instances of a systemd
oneshot unit. Each instance ran eight rounds in the same Python
interpreter. We shut down cleanly, copied each disk and booted the copy
on the other kernel. Both directions recovered the previous boot's exact
service journal and all five SQLite rows.

In 160 rounds under Keruba, each instance returned to its initial three
open descriptors. Its reported resident size stayed flat from the second
sample through the eighth. This measures the service process at the end
of each round. It cannot rule out a kernel resource leak. The test uses a
single database client and orderly poweroffs. It does not measure concurrent
transactions or crash recovery. The separate
[threaded SQLite service](../threads/README.md#threaded-sqlite-service)
tests four overlapping clients, lock contention, snapshot visibility and
a handoff in each direction.

## How to reproduce

Use a completed [AArch64 paired cloud run](cloud.md) or an
[x86-64 KVM run](../x86_64/ubuntu/README.md) on the same host. Keep
the original result, kernels and pristine disk. For x86-64 add
`--x86_64` to the build and set `cloud` to that run's directory. Use
a new output directory for each run. Allow space for four private
copies of the 2 GiB disk per CPU count.

```sh
cloud=target/ubuntu-server-check
kernel=$(bash scripts/linux_build.sh --network --server-root)
for n in 1 4; do
    out="target/ubuntu-service-$n"
    python3 -B compat/ubuntu/service_check.py "$out" --cloud-run "$cloud" --kernel "$kernel" --cpus "$n"
    python3 -B compat/ubuntu/service_check.py "$out" --cloud-run "$cloud" --cpus "$n" --review
done
python3 -B -m unittest discover -s compat/ubuntu -p 'test_service*.py'
```

The [host runner](service_check.py) sends the [guest source](service_guest.py)
over the console. Set `--starts` to 3 through 20 on both commands to vary
the number of instances. The default is five. Review checks the private
launch records, kernel and disk hashes, serial command and response streams,
shutdown and offline filesystem results. The public record stores summaries
and hashes. Full disks and serial streams remain on the test machines.

## Offline thread comparisons

On a [long four-CPU Arm run](../results/thread-maintenance-20270101.json)
systemd started `fwupd-refresh.service`. Keruba could not change the
group for the user keyring. The unit exited with `237/KEYRING` and the
service check failed even though all five application starts passed.
The kernel still has a single-user model.

Standalone runs keep the distribution timers enabled by default.
The version 6 [thread comparison](../threads/README.md#run-the-thread-gate)
uses `--mask-fwupd-timer` on both offline guests. For a standalone
reproduction with that setting, supply the flag on both the run and
the review. It adds `systemd.mask=fwupd-refresh.timer` to the kernel
command line for this boot only. Each guest must report the timer
as masked and inactive. The reviewer checks that response, the exact
command line and the normal system health checks, including failed
units. The standard Ubuntu boot, service and timer comparisons have
no such mask.

[Four additional Arm boots](../results/thread-mount-rejected-20270101/README.md#the-same-service-with-and-without-the-offline-setting)
on internal storage used the same Python workload with and without
the timer mask. Both Linux boots and the offline Keruba boot passed.
Keruba at `b216ca6` with the timer enabled completed the application
checks, then failed the full comparison at `237/KEYRING`. No other
timer was disabled for the comparison.

## What a pass requires

* A selector reads the expected payload over a Unix socket pair, a child
  prints the expected line and exits with status 42, and an asyncio timer
  completes.
* A child sends SIGUSR1 while its parent waits on an empty pipe. The
  child cannot write the byte that finishes the read until the handler
  acknowledges the signal. This checks Python's retry behavior. The
  [raw syscall comparison](../blocking/README.md) checks the kernel return
  separately.
* With the descriptor limit set to 32, allocation reaches `EMFILE`,
  releasing one descriptor permits another allocation, and cleanup
  restores the original limit and descriptor set. From round two onward
  sampled RSS must stay within 4 MiB of its warm-up value.
* Every round verifies a SQLite write and rolls it back. Each successful
  start then commits one row in WAL mode, checkpoints it and runs an
  integrity check. An independent reader verifies the contents on both
  boots. The second boot reads the previous journal with `journalctl -b -1`.
* Every expected start, iteration, resource sample and completion must
  appear in order. New warning text, failed generators or units, an
  unexpected exit status or a missing `running` state fail the check.

The original four-CPU x86-64 attempt imported `ctypes` to issue a raw
read. On Keruba at `cdfbd2d` importing `_ctypes` raised `MemoryError`
before the first iteration. The record includes that failed attempt and
its input and serial hashes. The paired runs above use Python's `os.read`
and the signal handshake.

A later four-CPU x86-64 diagnostic run still failed to import `ctypes`
after anonymous reservations became sparse. Samples showed refused
mappings, including a request for simultaneous write and execute
permission. A sample can miss a call, so this does not establish which
attempt ultimately stopped the import. The mapping restrictions remain
in force. The service only exercises the Python modules it imports.

## Warning comparison on 2026-12-31

The runner compares each boot to the retained cloud run on the same
architecture, CPU count and kernel family. It also lists differences from
the Linux reference. It excludes only exact console echoes of source
transfer commands from the warning comparison. It keeps repeated warnings
such as the two obsolete XFS unit settings seen again after daemon reload.

At `cdfbd2d` Keruba reported a denied core-limit change, two unsupported cgroup
mount-option probes, missing netlink, a timezone event failure reporting
`EBADF` and a journald IP-firewall warning. These are recorded limitations.
The successful starts say nothing about those facilities. No new warning
text appeared in the 16 reviewed boots.

## Temporary file cleanup

A scheduled run of `systemd-tmpfiles-clean.service` on Arm at `09fd064`
failed with `211/IOPRIO` while the application service was running. The
application still passed all five starts. An explicit start on x86-64 at
`db45c7e` reproduced the failure. The systemd unit requests idle I/O
priority before executing the program. Keruba now implements
[per-thread I/O priorities](../thread-ioprio/README.md). Its synchronous
block driver still handles requests in submission order.

The [record](../results/ubuntu-cleanup-20261231.json) includes both
failures and eight paired boots at `596c58c` and Linux 6.12.121. Each
boot uses its own copy of the pristine root. The [guest](cleanup_guest.py)
checks the installed class and starts the unmodified unit twice. It
requires two increasing start timestamps and successful normal exits.
The [reviewer](cleanup_check.py) checks that systemd still reports
`running`, compares warnings with the existing cloud run and checks
each stopped filesystem offline. Starting the unit explicitly avoids
depending on how long a boot takes.

```sh
for n in 1 4; do
    out="target/ubuntu-cleanup-$n"
    python3 -B compat/ubuntu/cleanup_check.py "$out" --cloud-run "$cloud" --kernel "$kernel" --cpus "$n"
    python3 -B compat/ubuntu/cleanup_check.py "$out" --cloud-run "$cloud" --kernel "$kernel" --cpus "$n" --review
done
```

## Watching the timezone file

The [paired check](../results/ubuntu-timezone-20261231.json) passed all
eight fresh boots on standard Server kernels at `ff628e5` and the Linux
6.12.121 controls. AArch64 TCG and x86-64 KVM each ran with one and four
CPUs. Each boot started in UTC. We replaced the `/etc/localtime` symlink
with one for Chicago and then restored UTC. PID 1 reported both changes
and recalculated the same 12 timers each time, including `fstrim.timer`.
The guest restored its original logging settings, and the runner checked
each disk offline after shutdown. Other warnings remain. See the original
[warning comparison](#warning-comparison-on-2026-12-31) for context.

Use a complete cloud run from the same machine as in the
[service test](#how-to-reproduce). Each check uses fresh copies of that
disk. On x86-64 add `--x86_64` to the kernel build. Replay needs the
original launch inputs, raw serial logs and disk copies.

```sh
kernel=$(bash scripts/linux_build.sh --network --server-root)
for n in 1 4; do
    out="target/timezone-$n"
    python3 -B compat/ubuntu/timezone_check.py "$out" --cloud-run "$cloud" --kernel "$kernel" --cpus "$n"
    python3 -B compat/ubuntu/timezone_check.py "$out" --cloud-run "$cloud" --kernel "$kernel" --cpus "$n" --review
done
```

The checker rejects missing, repeated or out-of-order notices,
fewer than 12 timer names, differing timer sets at either change or
across kernels, and the previous watch setup warning.

Ubuntu's systemd 259.9 [watches the symlink itself](https://github.com/systemd/systemd/blob/v259.9/src/core/manager.c#L406-L435).
It opens `/etc/localtime` with `O_PATH | O_NOFOLLOW` and installs the
[inotify watch using a proc descriptor link](https://github.com/systemd/systemd/blob/v259.9/src/basic/inotify-util.c#L40-L54).
When the watch failed with `ENOENT`, systemd found procfs mounted and
[reported `EBADF`](https://github.com/systemd/systemd/blob/v259.9/src/basic/fd-util.c#L1104-L1117).
In the original x86-64 diagnostic boot PID 1's first `inotify_add_watch`
returned `ENOENT` just after a successful `readlinkat` and before a
successful probe of the filesystem type. The earlier observation that
`waitid` also returned `EBADF` concerned a different operation.

The watch now follows the same synthetic descriptor link as `readlinkat`.
The watch takes its identity from the opened inode. A later close, reuse
of the descriptor number or rename cannot redirect an existing watch.
Watching the synthetic proc link itself with `IN_DONT_FOLLOW` is still
unsupported. The ordinary symlink and the file it names can be watched
independently.

Run the [inotify probe](inotify_probe.py) with the pinned Ubuntu Linux
reference images from the cloud runs. This small fixture uses TCG.
The x86-64 reference needs the Ubuntu inotify configuration.

```sh
arm=$(bash scripts/linux_build.sh --network --server-root)
x86=$(bash scripts/linux_build.sh --x86_64 --disk)
python3 -B compat/ubuntu/inotify_probe.py --out target/watch-arm \
  --kernel "$arm" --linux "$arm_cloud/linux.Image"
python3 -B compat/ubuntu/inotify_probe.py --x86-64 --out target/watch-x86 \
  --kernel "$x86" --linux "$x86_cloud/linux.bzImage"
```

Both kernels run the same archive for file and directory events. The
probe checks that direct and proc-fd watches get the same watch number,
a closed descriptor disappears, a reused descriptor selects the new
target and epoll delivers exactly one move event for the original link.
The full Arm Keruba check also exercises `cgroup.events`. On the pinned
Arm Linux control we saw delayed delivery after leaving the group and
no `IN_IGNORED` within two seconds of removing it. That last behavior
remains a difference, so the paired file checks exclude the cgroup case.
