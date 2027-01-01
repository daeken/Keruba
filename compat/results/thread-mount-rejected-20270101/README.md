# Ubuntu Server boots that stopped at mount

## Where the disk images lived

We checked the four original QEMU launch files against their recorded
SHA-256 digests and matched all four saved consoles. Each launch used a
writable local file on the same Linux host. Resolving each image path
on that host with `findmnt -T` identified its local ext4 volume on
RAID10, including for both Arm guests.

### Interruptions on the external drive

The [three local runs](interrupted.json) had already reached userspace.
The original QEMU launch paths placed all three writable images on the
laptop's external volume. All three QEMU diagnostic files have modification
times within 03:00:01 UTC on 1 January 2027. That is 21:00:01 on 31 December
in Chicago. Each reported signal 15.

| Arm run | Guest | Evidence |
| --- | --- | --- |
| `g8b-a` | Keruba, four CPUs | systemd could not open unit files. Bash could no longer run Python. |
| `g9-a` | Keruba, four CPUs | Programs failed with I/O errors, including systemctl during shutdown. |
| `g11-a` | Linux, one CPU | The virtual disk reported 11 read and 12 write errors. QEMU could not flush the image at close. |

### When the volume disappeared

At **02:57:51 UTC** (20:57:51 in Chicago), macOS reported that the
external USB volume disappeared. All three guests were running.
The [host log extract](host-removal.json) records two events.

| UTC time | Observation |
| --- | --- |
| 02:54:20.392 | The [runner](../../ubuntu/cloud_check.py) saved the Linux control’s launch record just before starting QEMU. |
| 02:57:51.485 | macOS reported the disappearance of the volume path containing all three writable images. |
| 02:57:51.715 | The storage service registered a mounted APFS disk as missing. Its UUID matched the external volume when we checked it again. |
| 03:00:01.200–03:00:01.433 | The three QEMU diagnostic files were written. The Linux one says the final flush failed with `Device not configured`. |

The first disk error in Linux appeared 210.391 seconds after the guest
clock started. The path disappeared 211.093 seconds after the host
wrote the launch record. These clocks have different origins. The
timing and the host messages strongly implicate the loss of the drive.
They cannot identify the physical cause or tell which writes survived.

The extract omits host paths, process IDs and disk identifiers. Its
[offline check](../../diagnostics/test_interrupted_disks.py) matches
all three launch digests and checks the timing against the consoles.
Verifying the volume identity separately requires the original host logs.

All three QEMU processes returned status zero. The Server checker rejected
each run because QEMU also wrote diagnostics. We kept the original
launch, input, status, console and diagnostic file digests and modification
times, along with the I/O error lines from each console. In the published
commands and QEMU messages, placeholders replace host paths and the
sender PID. The [offline test](../../diagnostics/test_mount_repeat.py)
checks that these messages still disqualify an otherwise successful
QEMU exit.

### How many tests saw disk errors?

We screened [640 saved launch records](external-launches.json.gz)
from 11:28 UTC on 31 December to 11:28 UTC on 1 January. Each had a
QEMU raw block device pointing to the external volume. The window uses
the launch file's modification time. The last timestamp is the latest
recorded time for the console, QEMU diagnostics or status.

| External image | Keruba power-down | Linux power-down | Disk errors | Missing network device |
| --- | ---: | ---: | ---: | ---: |
| Writable | 309 | 281 | 3 | 0 |
| Read-only | 23 | 22 | 0 | 2 |

All three launches with I/O errors span the recorded disappearance.
The other two incomplete boots were early musl trials without the
VirtIO network device that Keruba expected. Each printed
`VirtIO net device missing` after identifying its read-only root.
All 640 QEMU exit codes were zero.

The archive records the launch, console and stderr digests and the
patterns used to flag I/O errors. We checked the last console line for
a power-down marker. This counts saved records, including repeat
commands. It does not establish that each workload passed, cover
lost logs or check the contents of all 640 images. The
[offline test](../../diagnostics/test_interrupted_disks.py) checks
the totals, timestamps and the three matches to the interrupted runs.
Reclassifying the original consoles needs the local run directories.

### What survived on the external drive

We read a retained 2 GiB Ubuntu Server image and all three interrupted
disks from the laptop's external volume. The base image matched the
[fixture hash](../../ubuntu/cloud.py) and the starting hash in all
three launch files. It passed all five read-only filesystem checks.

The [disk observations](interrupted-disks.json) include two reads of
each original, the ext4 feature flags, the checker output and the hashes
of the private copies. The three interrupted images needed journal
recovery. We ran `e2fsck -p -E journal_only` **only on copies**. We then
ran `e2fsck -fn` on each recovered copy.

| Interrupted guest | After journal recovery |
| --- | --- |
| Keruba `g8b-a` | All five passes completed without a warning. |
| Keruba `g9-a` | All five passes completed without a warning. |
| Linux `g11-a` | Free-block and free-inode counts still disagreed with the checker's counts. |

For Linux, the first check after journal recovery reported 210,638 free
blocks against 208,583 counted, and 10,907 free inodes against 10,889
counted. **The command still exited zero.** The Ubuntu disk checker
[rejects that exact output](../../ubuntu/test_cloud.py), even when
the recovery flag is clear.

A second Linux copy reproduced both discrepancies. We ran `e2fsck -fp`
on that copy only. It returned 1 and the next read-only check returned
zero with all five passes and no warning. The final free counts were
208,531 blocks and 10,889 inodes. The copies were temporary. We never
mounted the originals or wrote recovery changes back to them. Every
original matched its hash after inspection.

These tests check ext4 structure. They cannot say which application
writes reached the disk, whether another copy elsewhere is intact or
what interrupted the connection. All three runs remain excluded.
Recheck the records with
`python3 -B -m unittest compat.diagnostics.test_interrupted_disks`.

### Repeating the workloads on the internal SSD

We repeated the three interrupted launches on the laptop, one at a
time. Each started with a private copy of the original Ubuntu Server
fixture on the internal SSD. The starting SHA-256, guest kernel, QEMU
executable, virtual CPU count, launch options and console input match
the corresponding original. File paths changed, and so did host load
and timing. Only the Linux and `d6b2b82` launches mask the firmware
refresh timer. None masks the cleanup timer. All original runs remain
excluded.

| Repeat | What the guest did | Full result |
| --- | --- | --- |
| [Linux, one CPU](internal/g11-a.json.gz) | Four SQLite connections worked through three batches. A separate reader verified all 12 rows. | Passed |
| [Keruba, four CPUs, `5e3a5b3`](internal/g8b-a.json.gz) | All five Python service starts passed. A reader found the five rows. A cleanup unit failed at shutdown. | Rejected |
| [Keruba, four CPUs, `d6b2b82`](internal/g9-a.json.gz) | All five service starts passed. The reader found all five rows. | Passed |
| [Keruba, `5e3a5b3` again](internal/g8b-a-retry.json.gz) | The same service and five-row check passed. Shutdown completed. | Passed |

All four new disks passed the five read-only filesystem checks. QEMU
returned zero with empty stderr. None of the repeats logged a disk
error. These are separate results for the same initial data.
They do not establish what the interrupted boots would have done.

#### A service failure after the application finished

In the first `5e3a5b3` repeat, the console reported `system=running`
and reached `CLOUD-CHECK END`. While the guest was stopping services,
systemd reported that the main process of `systemd-tmpfiles-clean.service`
ended with `status=15/TERM`. The next line marked that unit failed.
The [ordinary comparator](../../ubuntu/service_check.py) rejected
the complete boot. Running the application checks on the earlier part
of the transcript lets us describe what completed before the failure.

The installed timer specifies `OnBootSec=15min`. We extracted
`system.journal` read-only from the stopped private copy. It passed
`journalctl --verify`. The fifth application success appears at
878.698 seconds on the guest clock. The timer's 900-second mark fell
before the journal stopped at 936.160 seconds. There was no separate
entry for the cleanup service in the stored journal, so its actual
start time and the sender of SIGTERM are unknown. This differs from
the earlier [I/O priority error](../../ubuntu/service.md#temporary-file-cleanup).

The successful retry of that same kernel finished earlier. The
journal stopped at 849.455 seconds, before the timer's 900-second
mark. The console shows the timer stopping. We have no evidence that
the cleanup service itself ran in that retry. The successful `d6b2b82`
boot ran longer. Its journal stopped at 934.572 seconds. Crossing 900 seconds alone does not predict the
outcome. All three Keruba journals passed verification. Each contained
four messages about ACL operations and two about the missing
`/sys/dev/block` directory.

The [offline test](../../diagnostics/test_interrupted_disks.py)
checks the original input hashes, launch settings and guest consoles
against the [reference warnings](internal/warnings.json.gz). It
requires the same rejection for the failed boot. The Linux console
uses the same build-host redaction as the thread comparisons.
Rechecking the guest journal and disk contents needs the retained files.

### The same service with and without the offline setting

We then ran the Python service on Linux 6.12.121 and on the standard
Server build of [Keruba at `b216ca6`](https://github.com/daeken/Keruba/commit/b216ca653d723b669ceb95b967569652843e1aa5).
Each of the four boots used a fresh internal SSD copy of the same
Arm root, four virtual CPUs and the same QEMU executable. Both
kernels received the console input from `g8b-a` with ordinary timers.
The offline runs used the `g9-a` input, which checks that the firmware
refresh timer is masked and inactive. The cleanup timer stayed enabled.

| Firmware refresh timer | Linux | Keruba |
| --- | --- | --- |
| Distribution default | [Passed](internal/service-linux.json.gz) | [Rejected at shutdown](internal/service-current.json.gz) |
| Masked for this boot | [Passed](internal/service-linux-offline.json.gz) | [Passed](internal/service-current-offline.json.gz) |

The five starts, SQLite integrity check and five-row read all passed
in each guest. QEMU returned zero with empty stderr. All four disks
passed their read-only checks. In the rejected boot, systemd first
reported a problem connecting standard output to the journal after
`CLOUD-CHECK END`. It then logged a group change failure while setting
up the keyring for `fwupd-refresh.service`. That unit exited with
`237/KEYRING`. This is the same [single-user limit](../../ubuntu/service.md#offline-thread-comparisons)
observed in an earlier comparison. We saw no new disk errors.

These four boots compare the two settings. Completing a default boot
does not establish that the timer fired. Passing with the timer
masked does not demonstrate firmware refresh support. The
[offline checks](../../diagnostics/test_interrupted_disks.py) require
the full rejection and check the separate, successful application
results from before shutdown.

In the separate [cleanup test](../../ubuntu/service.md#temporary-file-cleanup)
we start the installed cleanup unit explicitly twice per boot. The
[Arm](../thread-gate-bee1222/aarch64.json) and
[x86-64](../thread-gate-bee1222/x86_64.json) records at `bee1222` show
sixteen successful starts across eight boots. These cover ordinary
completion. The shutdown interruption remains a separate result.

### Mount timeouts on the server

The [host activity samples](host-samples.json) cover the same four
launch and console files. Times below are UTC on 1 January 2027.
The two file modification times bracket each recorded run to the
second as recorded by the host. The activity figure comes from the backing device's
roughly ten-minute `sar -d -p` interval ending at or just after the
console file was written.

| Guest | Launch file | Console file | Host sample | Busy |
| --- | --- | --- | --- | ---: |
| Arm `5858c7a` | 04:59:09 | 05:00:01 | 04:50:01–05:00:01 | 99.51% |
| Arm `9facf89` | 05:06:33 | 05:07:21 | 05:00:01–05:10:00 | 99.59% |
| x86-64 `5bdd9ab` | 05:27:07 | 05:27:49 | 05:20:00–05:30:03 | 97.71% |
| x86-64 `203fcd0` | 07:43:55 | 07:44:54 | 07:40:01–07:50:01 | 100.00% |

“Busy” is the fraction of the interval with I/O in progress. The JSON
also records the mean queue length and mean I/O time in milliseconds.
All three measures describe the whole array. They cannot tell us how
long any one request waited or establish why a guest timed out.

### Where the four boots stopped

Each stopped disk differed from its input at exactly **five bytes**
out of 2,147,483,648. We read every byte of each pair without mounting
either image. Both SHA-256 values matched the original records.
For `5858c7a` we compared against the previous Linux writer's output.
The other three inputs were the pristine Server fixtures.

| Byte offsets from the start of the disk | Change in all four [comparisons](changed-bytes.json) |
| --- | --- |
| 1,120 | The ext4 incompatibility flags changed from `0x2c2` to `0x2c6`, setting the journal recovery bit. |
| 2,044–2,047 | All four bytes of the superblock checksum changed. The old and new checksums were valid. |
| Everywhere else | The bytes were identical. |

On an initially clean filesystem the [mount path](../../../kernel/linux/src/ext4/journal/recovery.rs)
reads the namespace before [writing the marker and flushing it](../../../kernel/linux/src/ext4.rs).
Each boot got as far as submitting the marker write. For three boots,
the disk alone cannot distinguish a late write completion from a wait
for the following flush. For `203fcd0` the
[guest log](flush-x86_64-203fcd0/serial.bin) identifies the flush.
None of the comparisons establishes why a deadline expired or what
would have survived a power loss.

With the retained input and stopped images, repeat one comparison with

```sh
python3 -B compat/diagnostics/mount_delta.py x86_64-203fcd0 "$initial" "$stopped"
```

The [comparison](../../diagnostics/mount_delta.py) opens both files
read-only and checks the expected hashes, size, changed bytes and
superblock checksums. Run `python3 -B -m unittest compat.diagnostics.test_mount_delta`
without the images to check the saved results and exercise the
comparator on small inputs.

### Successful boots in the same period

[Five earlier boots](nearby-boots.json.gz) on this array reached
Ubuntu systemd and powered off. Each used the same QEMU settings as
the corresponding failed boot, with file paths normalized.

- Three x86-64 runs at `5bdd9ab` used the same kernel and starting
  disk hashes as the four-CPU failure. They ran Python, a thread
  pool and a service. The failed boot stopped before it could receive
  the commands for its SQLite workload.
- At `5858c7a` the Arm SQLite writer booted a pristine image.
  The handoff started from Linux's output and failed. Both fell
  in the same 99.51% busy interval.
- The x86-64 compression control at `203fcd0` booted the same disk
  bytes and received the same commands. The timed-out run used an
  instrumented kernel. Both fell in the same 100% busy interval.

These are selected comparisons. They show that the original x86-64
root could boot and that high array activity alone did not predict
the outcome. Neither observation isolates the reason for an individual
timeout. The [offline checks](../../diagnostics/test_mount_repeat.py)
compare the inputs and replay the five consoles through shutdown.

## Four repeats on the same array

On 1 January we ran each case again on the original host ext4 volume.
We used the same kernel, QEMU executable, settings and starting guest
disk bytes. Each run got a fresh, writable copy. We matched the commands
the harness planned to send. The earlier failures stopped before the
guests could receive them.

We ran one VM at a time after the other Keruba jobs on that host
finished. All four completed. We rechecked each
capture offline, then ran `e2fsck -fn` on the powered-off copy. Every
check completed all five passes with status zero and left the disk hash
unchanged. The four stopped images also still match their original
post-failure hashes.

| Repeat | Start UTC | QEMU time | Array busy | Result |
| --- | ---: | ---: | ---: | --- |
| [x86-64 `203fcd0`](raid/x86_64-203fcd0.json.gz) | 10:30:24 | 21.66 s | 16.64% | Both compression workers checked their data. The one-CPU trace showed no overlap. |
| [x86-64 `5bdd9ab`](raid/x86_64-5bdd9ab.json.gz) | 10:31:06 | 23.28 s | 14.62% | The SQLite worker left four committed rows in the log and exited with status 23. |
| [Arm `9facf89`](raid/aarch64-9facf89.json.gz) | 10:31:45 | 114.83 s | 5.72% | Python joined all 32 workers in eight batches and returned to one thread. |
| [Arm `5858c7a`](raid/aarch64-5858c7a.json.gz) | 10:34:00 | 123.13 s | 6.22% | Keruba recovered four committed rows and no pending rows from Linux. It persisted a fifth row. |

The repeat figures use the change in the array's busy-millisecond
counter from immediately before to immediately after each QEMU run.
These are whole-boot windows of different lengths. The earlier ten-minute
samples include different activity and use different boundaries. Neither
measurement isolates a guest request. The successful repeats show the
same inputs can boot on the same storage. The earlier timeouts remain
failures and the cause is open.

The compressed records include portable launches, the new consoles, host
counter readings, disk hashes and disk check output. To review them from
the repository root, run
`python3 -B -m unittest compat.diagnostics.test_mount_repeat`.
This also checks the interrupted local runs and compares the original
host samples with the retained launch and console hashes.

## Timing the virtual disk

We repeated the four workloads again using the same kernels, starting
disk bytes and planned console input. On these runs we asked QEMU to
measure completed requests on the guest root device. The additional
monitor changes how QEMU starts and stops. Another Arm comparison
was active on the same host. These are separate observations from
the four uninstrumented repeats above.

Each count covers one entire boot. The adjacent column gives the
interval containing the slowest completion of that type. A range
includes its lower limit and excludes its upper limit.

| Guest | Reads | Slowest read | Writes | Slowest write | Flushes | Slowest flush |
| --- | ---: | --- | ---: | --- | ---: | --- |
| [x86-64 `203fcd0`](latency/x86_64-203fcd0.json.gz) | 21,417 | under 1 ms | 1,036 | under 1 ms | 190 | 2–5 s |
| [x86-64 `5bdd9ab`](latency/x86_64-5bdd9ab.json.gz) | 21,904 | under 1 ms | 1,595 | under 1 ms | 250 | 2–5 s |
| [Arm `9facf89`](latency/aarch64-9facf89.json.gz) | 21,623 | 1–10 ms | 1,159 | under 1 ms | 219 | 2–5 s |
| [Arm `5858c7a`](latency/aarch64-5858c7a.json.gz) | 20,652 | 1–10 ms | 1,554 | 10–100 ms | 311 | 2–5 s |

Every workload finished and every new root passed a read-only disk
check. Each guest saw exactly one flush in the 2–5 second interval.
All 85,596 reads and 5,344 writes took less than 100 ms. The other 966
flushes took less than one second. The histogram does not tell us when
that longer flush happened. We
rechecked the four stopped originals against their earlier hashes.
Nothing here times a request from a failed run. These measurements
cover the virtual device. They cannot distinguish time spent in the
host filesystem, the array or the rest of the QEMU I/O path.

The [monitor](../../diagnostics/block_latency.py) starts QEMU paused
with a private local socket. It enables response-time histograms on
`rootfs`, checks the initial counters, resumes the guest and reads the
results after guest shutdown. See the
[QEMU command reference](https://www.qemu.org/docs/master/interop/qemu-qmp-ref.html)
for `block-latency-histogram-set` and `query-blockstats`.
The reviewer requires a matching launch digest, the same device, a
guest-initiated stop, complete bin counts and no failed or invalid
requests. An incomplete capture cannot pass. To reproduce the timing
run, use a separate directory and add `--block-latency` to both
[commands below](#repeating-a-previous-mount-timeout).

### Preparing the private disk before launch

We compared two ways to start the same guest. Each trial copied
and hashed its own writable disk, then did one of the following before
starting QEMU.

- **Sync** called `fsync` on the new copy and waited for it to finish.
- **Pause** waited without requesting a sync. For each input the
  requested pause was the first sync time rounded up to a millisecond.

We recorded the actual time spent on that step separately from
the time QEMU measured for the guest. The x86-64 `203fcd0` case ran
twice in opposite orders. The other inputs ran once each way.
The table follows the order of execution.

| Boot and preparation | Time before launch | Flushes | At least 1 s | Longest flush |
| --- | ---: | ---: | ---: | ---: |
| [x86-64 203fcd0, sync](copy/4-sync0.json.gz) | 4,498.5 ms | 185 | 0 | 100 ms–1 s |
| [x86-64 203fcd0, pause](copy/4-wait0.json.gz) | 4,499.0 ms | 190 | 1 | 2–5 s |
| [x86-64 203fcd0, pause](copy/4-wait1.json.gz) | 4,499.1 ms | 185 | 1 | 2–5 s |
| [x86-64 203fcd0, sync](copy/4-sync1.json.gz) | 4,379.9 ms | 185 | 0 | 10–100 ms |
| [x86-64 5bdd9ab, sync](copy/2-sync0.json.gz) | 4,510.6 ms | 244 | 0 | 10–100 ms |
| [x86-64 5bdd9ab, pause](copy/2-wait0.json.gz) | 4,511.0 ms | 249 | 1 | 2–5 s |
| [Arm 9facf89, sync](copy/3-sync0.json.gz) | 4,441.0 ms | 239 | 0 | 100 ms–1 s |
| [Arm 9facf89, pause](copy/3-wait0.json.gz) | 4,442.1 ms | 234 | 1 | 2–5 s |
| [Arm 5858c7a, sync](copy/1-sync0.json.gz) | 3,509.2 ms | 321 | 0 | 100 ms–1 s |
| [Arm 5858c7a, pause](copy/1-wait0.json.gz) | 3,510.1 ms | 307 | 1 | 2–5 s |

All 1,174 guest flushes in the five sync trials took less than
one second. Across 1,165 flushes in the five pause controls, each boot
had exactly one flush in the 2–5 second interval. The host spent 3.51
to 4.51 seconds syncing each copy before QEMU started. That time was
outside the guest's deadline.

These are ten new boots of the same four workloads. The kernel,
starting disk bytes, QEMU version and planned input match the
originals. Other jobs used the host, so total elapsed time and host
load varied. Every trial passed the workload, shutdown and read-only
disk checks. The original disks still matched their recorded hashes.

This experiment asks whether host work from copying a disk can affect
guest flush times. It cannot establish what caused a previous timeout
or show how storage would behave during a power cut.

To repeat it, use the [commands below](#repeating-a-previous-mount-timeout)
in a fresh directory with `--block-latency --sync-copy` for both
collection and review. Use another new directory and replace
`--sync-copy` with `--wait-copy-ms N` for the pause control.
Take N from `copy.elapsed_ns` in the first sync report, rounded up to
whole milliseconds. The [tests](../../diagnostics/test_mount_repeat.py)
verify the delay request, timing counters and launch order.

### Measuring the first flush

Does the delay come at the start of the boot? We repeated all four
workloads twice more, with and without syncing the new disk before
launch. This time the [QEMU monitor](../../diagnostics/block_latency.py)
read the counters after a 25 ms pause between queries. It kept the last
sample with no completed flushes and the first with at least one.
Each boot used a fresh copy of its recorded input on the same array.

| Boot | Writes at sample | Flushes at sample | Time in those flushes | Later flushes ≥1 s |
| --- | ---: | ---: | ---: | ---: |
| [x86-64 203fcd0, no sync](first-flush/4-direct.json.gz) | 1 | 1 | 2,936.397 ms | 0 |
| [x86-64 203fcd0, sync](first-flush/4-sync.json.gz) | 1 | 1 | 36.925 ms | 0 |
| [x86-64 5bdd9ab, sync](first-flush/2-sync.json.gz) | 1 | 1 | 32.657 ms | 0 |
| [x86-64 5bdd9ab, no sync](first-flush/2-direct.json.gz) | 1 | 1 | 3,002.912 ms | 0 |
| [Arm 9facf89, no sync](first-flush/3-direct.json.gz) | 1 | 1 | 3,855.030 ms | 0 |
| [Arm 9facf89, sync](first-flush/3-sync.json.gz) | 1 | 1 | 31.525 ms | 0 |
| [Arm 5858c7a, sync](first-flush/1-sync.json.gz) | 1 | 1 | 46.754 ms | 0 |
| [Arm 5858c7a, no sync](first-flush/1-direct.json.gz) | 1 | 1 | 4,180.398 ms | 0 |

Every first nonzero sample contained one completed write and one
completed flush. The table therefore shows the time QEMU attributed
to that first flush. QEMU times the request independently of our polling.
A sample with two completions would give a total for the pair and
would leave the duration of the first flush unknown.

Without a host sync, the first flush took 2.94 to 4.18 seconds.
After a host sync it took 31.5 to 46.8 milliseconds. All 1,947 later
flushes in the eight boots took less than one second.

These observations show when the delay occurred in these new boots.
They do not identify which request took too long in three of the four
original failures. A write count alone cannot tell us the offset of the
write or how much time the host spent on unrelated I/O.

All eight guests completed their workloads and powered down. Each
disk passed a separate read-only filesystem check. We verified the
original disk hashes again. The [normal Server runner](../../ubuntu/cloud.md)
now waits for the host to sync each new copy before starting the guest.
This keeps the same guest timeouts and leaves the original failed
runs excluded.

For each [command below](#repeating-a-previous-mount-timeout), add
`--block-latency --first-flush`. Run a separate comparison with
`--sync-copy` added to both commands. The [offline tests](../../diagnostics/test_mount_repeat.py)
check the ordering of the samples, replay the timing counters and
match each result against the console and starting inputs.

### Which request timed out?

On the [one-CPU x86-64 guest](delay/README.md), we completed the first
write on the host and delayed its reply beyond the two-second deadline.
In a different boot we delayed the first flush reply beyond its
30-second deadline. Both stopped disks match the original in all
2,147,483,648 bytes. Only the console identifies the outstanding
operation. The workload completed with a shorter flush delay and with
no added delay. See the [test procedure](delay/README.md#reproduce-a-comparison)
for the commands and limits.

On the [three four-CPU guests](delay/README.md#three-four-cpu-kernels-without-the-operation-name)
the two longer delays also reproduced the original console byte for
byte. The four-second flush delay and the control both let each guest
finish its workload. Across the 16 new boots, eight were expected
refusals and eight were complete application passes. We checked the
[original disk hashes](delay/original-disks.json) again afterward.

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

## Repeating a previous mount timeout

[`mount_repeat.py`](../../diagnostics/mount_repeat.py) uses the original
kernel, QEMU, guest input and disk digests. The console driver and VM
settings must match before launch. It writes a new private disk and
checks the result again offline. On a Linux host with the retained
[Ubuntu Server inputs](../../ubuntu/cloud.md), run one case at a time.

```sh
python3 -B compat/diagnostics/mount_repeat.py aarch64-5858c7a "$out" \
    --cloud-run "$cloud" --kernel "$kernel" --writer-disk "$linux_output" \
    --device "$block_device"
python3 -B compat/diagnostics/mount_repeat.py aarch64-5858c7a "$out" \
    --cloud-run "$cloud" --kernel "$kernel" --writer-disk "$linux_output" \
    --review
```

Use the corresponding architecture and revision from `--help` for each
other case. Omit `--writer-disk` when the input is a pristine root.
Choose a backing block device by its kernel name. The runner verifies
that it backs the new image and reads its aggregate counters just before
and after QEMU. These counts include other processes on the host.
[Offline tests](../../diagnostics/test_mount_repeat.py) reconstruct all
four planned launches from their original observations.
