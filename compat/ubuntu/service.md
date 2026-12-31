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
transactions or crash recovery.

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

## Warning comparison on 2026-12-31

The runner compares each boot to the retained cloud run on the same
architecture, CPU count and kernel family. It also lists differences from
the Linux reference. It excludes only exact console echoes of source
transfer commands from the warning comparison. It keeps repeated warnings
such as the two obsolete XFS unit settings seen again after daemon reload.

Keruba still reports a denied core-limit change, two unsupported cgroup
mount-option probes, missing netlink, a timezone event failure reporting
`EBADF` and a journald IP-firewall warning. These are recorded limitations.
The successful starts say nothing about those facilities. No new warning
text appeared in the 16 reviewed boots.
