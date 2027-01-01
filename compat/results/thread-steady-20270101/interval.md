# Virtual disk requests during the SQLite service

We ran 4 more Ubuntu Server boots on the same RAID10 host.
Each row shows one writer boot with a fresh private disk. After a
clean shutdown, the other kernel booted a copy and read all 256 rows
and 66 journal messages. All 2 handoffs passed. Every disk
passed its offline filesystem check.

The first three counts cover virtual disk requests that completed
while the host waited for `systemctl start keruba-steady.service`.
That command waits for all 64 batches to finish. The fourth count
covers the entire boot, from before the first guest instruction
through shutdown. We recorded both on the same device during the
same run. These figures come from a separate set of boots from the
[original comparison](README.md#flushes-per-boot).

| Machine | Writer | Reads | Writes | Flushes | Whole-boot flushes | Total flush time during service |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| [x86-64, 4 CPUs](raid-window-x4.json.gz) | Linux | 194 | 1,510 | 904 | 949 | 34.20 s |
| [x86-64, 4 CPUs](raid-window-x4.json.gz) | Keruba | 699 | 33,222 | 4,889 | 5,096 | 73.14 s |

The service intervals contained 4,889 of
5,096 completed flushes on Keruba and
904 of 949 on Linux. Of these
5,793 interval flushes,
0 lasted at least a second.
Each total time adds up QEMU's per-request durations. Concurrent
operations can overlap, so the sum is different from elapsed wall time.

Other services can write to the same device. A request can also start
before the first sample or finish after the last one. The counts do
not identify individual processes, individual ext4 journal transactions
or the cause of a delay. They cannot establish a speedup. See the
[measurement steps](../../threads/steady.md#count-requests-while-the-service-runs)
and the [journal ordering contract](../../../verification/journal-order/README.md).

## Workload checks

The Ubuntu disks and the kernel under test match those in the other
[steady service runs](README.md). Each writer completed 256 transactions,
checked that 256 competing writers found the database busy, and verified
768 reader snapshots. Every batch ended with one thread and the same
three descriptors as at startup. The largest rise in resident memory
from the eighth batch was 8 KiB on Keruba
and 288 KiB on Linux, measured by each guest.

## Reproducing the measurements

Use the [same console workload](../../threads/steady.md) with
`--service-interval` during the run and again during review. The
[recorder](../../threads/service_interval.py) uses a second QEMU
monitor on a private Unix socket. It samples at the shell prompt
before the command and at the next prompt, before the host requests
a journal sync. The guest stays running during both readings.

To recheck the archives without booting a VM, run these commands at
the root of the repository.

~~~sh
python3 -B compat/threads/steady_record.py
python3 -B -m unittest compat.threads.test_service_interval compat.threads.test_steady_record
~~~

The replay reconstructs the commands, prompts, worker results and journal
digests from each console. It checks the root device, error counts,
timing bins and both readings against the launch and the final QEMU
counters. The [archive notes](README.md#how-to-check-the-results)
describe which checks need the full images.
