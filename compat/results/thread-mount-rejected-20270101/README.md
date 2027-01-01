# Ubuntu Server boots that stopped at mount

## Three four-CPU timeouts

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

## Separate repeats on RAM-backed disks

Each failed boot was repeated once, with the same four-CPU command,
QEMU executable, kernel, planned input and starting disk bytes. The
temporary writable disk copies were on the QEMU host's `/dev/shm`.
The firmware refresh timer was masked and inactive. All three guests
reached systemd and shut down normally. Timing and host load also
changed between runs, so these repeats cannot assign a cause.

| Starting point | Observation |
| --- | --- |
| [Arm Linux writer output](repeat/aarch64-5858c7a.json) | SQLite recovered four committed rows and no pending rows. It persisted a fifth and passed both integrity checks. |
| [x86-64 fresh root](repeat/x86_64-5bdd9ab.json) | The worker exited the process with status 23, leaving the expected four committed rows in the WAL and an empty main table. |
| [Arm fresh root](repeat/aarch64-9facf89.json) | Python joined the first worker and another 32 in eight batches. TLS, affinity, timeout and resource checks passed. |

The runner rechecked each boot from its saved files. A further read-only
`e2fsck -fn` of each retained copy returned zero without skipping recovery.
The image hashes before and after this check matched the post-boot hash.
No new console warning appeared against the four-CPU
[reference warnings](repeat/warning-baselines.json).

From the repository root, run
`python3 -B -m unittest compat.threads.test_mount_repeats` to replay the
six consoles, check the input and launch records and compare the disk
check results. The repository holds the logs and hashes. Rerunning
`e2fsck` requires the retained disk images. The
[controlled delay tests](../../diagnostics/block_wait.md) use another
fixture and a newer kernel.

## A later flush timeout on one CPU

During the [Ubuntu compression comparison](../../thread-compression/README.md),
the instrumented x86-64 image at `203fcd0` stopped before it could start
`/sbin/init`. Its [serial log](flush-x86_64-203fcd0/serial.bin) records
a flush with no completion after 30,000,009,004 ns. The limit was
30,000,000,000 ns. The boot and disk shutdown both reported errno 110.
The [report](flush-x86_64-203fcd0/report.json) keeps the portable command,
kernel, input and output disk hashes and the digest of the planned
console input. No commands ran. This boot remains a failure.

Both disk hashes and the [read-only check](flush-x86_64-203fcd0/check.txt)
match the earlier four-CPU `5bdd9ab` failure. The older console does not
identify the failed operation. Several jobs shared the storage host.
The captures do not establish why the device missed the deadline.

The first check skipped journal recovery. We verified a separate copy
against the stopped image hash and ran [journal replay](flush-x86_64-203fcd0/replay/apply.txt)
using `e2fsck -p -E journal_only` on that copy. The
[recovery flag cleared](flush-x86_64-203fcd0/replay/result.json).
A second [read-only check](flush-x86_64-203fcd0/replay/verify.txt)
completed all five passes without a warning. The original disk was
hashed again and was unchanged.
