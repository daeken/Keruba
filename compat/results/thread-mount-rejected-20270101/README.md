# Three Ubuntu Server boots stopped at mount

Each four-CPU guest reported `Keruba boot refused ext4 errno 110`
before PID 1 started. None reached its test program. All three runs
remain excluded from the [combined results](../README.md#combined-thread-comparisons).

| Architecture | Kernel | Planned work | Disk at launch |
| --- | --- | --- | --- |
| AArch64 TCG | [5858c7a](aarch64-5858c7a.serial.bin) | SQLite WAL after exit | Copy of Linux writer output |
| x86-64 KVM | [5bdd9ab](x86_64-5bdd9ab.serial.bin) | SQLite WAL after exit | Fresh Server fixture |
| AArch64 TCG | [9facf89](aarch64-9facf89.serial.bin) | Python threads | Fresh Server fixture |

The [manifest](mounts.json) records the kernel and disk digests, the
planned serial input digest, the portable launch command, and the hashes
of the untouched serial and filesystem check logs. The harness saw the
guest stop before the first input phase and saved no exit status. The
QEMU stderr files were empty. Commands use `$QEMU`, `$KERNEL` and
`$ROOT` in place of host paths.

The disk changed in each case. A read-only `e2fsck -fn` on each
stopped disk exited with status zero **and skipped journal recovery**.
The logs for [the first Arm boot](aarch64-5858c7a.e2fsck.txt),
[x86-64](x86_64-5bdd9ab.e2fsck.txt) and [the second Arm boot](aarch64-9facf89.e2fsck.txt)
do not establish a clean unmount or successful replay.

Error 110 means a timeout. Several runs shared a busy storage host.
These captures do not identify the operation that timed out or establish
the cause. Any repeat uses a separate copy of its starting disk.
