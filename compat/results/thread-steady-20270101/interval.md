# Virtual disk requests during the SQLite service

We ran 16 more Ubuntu Server boots on the same RAID10 host.
Each row shows one writer boot on a fresh private disk. After a
clean shutdown, the other kernel booted a copy and read all 256 rows
and 66 journal messages. All eight handoffs passed. Every disk
passed its offline filesystem check.

The first three counts cover virtual disk requests that completed
while the host waited for `systemctl start keruba-steady.service`.
That command waits for all 64 batches to finish. The fourth count
covers the entire boot, from before the first guest instruction
through shutdown. QEMU monitored the same disk for both intervals.
These figures come from a new set of boots. The
[earlier measurements](README.md#flushes-per-boot) cover entire boots.

| Machine | Writer | Reads | Writes | Flushes | Whole-boot flushes | Total flush time during service |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| [Arm, 1 CPU](raid-window-a1.json.gz) | Linux | 226 | 1,233 | 864 | 917 | 26.07 s |
| [Arm, 1 CPU](raid-window-a1.json.gz) | Keruba | 737 | 34,637 | 5,116 | 5,357 | 63.91 s |
| [Arm, 4 CPUs](raid-window-a4.json.gz) | Linux | 226 | 1,590 | 902 | 955 | 31.91 s |
| [Arm, 4 CPUs](raid-window-a4.json.gz) | Keruba | 1,156 | 34,241 | 5,164 | 5,405 | 76.43 s |
| [x86-64, 1 CPU](raid-window-x1.json.gz) | Linux | 194 | 1,271 | 868 | 913 | 31.05 s |
| [x86-64, 1 CPU](raid-window-x1.json.gz) | Keruba | 700 | 33,988 | 4,886 | 5,103 | 72.88 s |
| [x86-64, 4 CPUs](raid-window-x4.json.gz) | Linux | 194 | 1,510 | 904 | 949 | 34.20 s |
| [x86-64, 4 CPUs](raid-window-x4.json.gz) | Keruba | 699 | 33,222 | 4,889 | 5,096 | 73.14 s |

During these intervals, QEMU completed 20,055 of 20,961 flushes
on Keruba (95.7%) and 3,538 of 3,734 on Linux (94.8%). Keruba
completed 5.7 times as many flushes as Linux during the services.
All 23,593 interval flushes took less than one second.
The time column sums QEMU's per-request durations. Some operations can
overlap, so this sum may differ from elapsed wall time.

Other services can write to the same device. A request can also start
before the first sample or finish after the last one. The counts do
not identify individual processes, individual ext4 journal transactions
or the cause of a delay. They cannot establish a speedup. See the
[measurement steps](../../threads/steady.md#count-requests-while-the-service-runs)
and the [journal ordering contract](../../../verification/journal-order/README.md).

## Data transferred and resident memory

| Machine | Writer | Read (MiB) | Written (MiB) | Maximum RSS growth (KiB) | Time for 64 batches |
| --- | --- | ---: | ---: | ---: | ---: |
| Arm, 1 CPU | Linux | 9.25 | 11.85 | 252 | 41.66 s |
| Arm, 1 CPU | Keruba | 25.83 | 230.38 | 0 | 277.68 s |
| Arm, 4 CPUs | Linux | 9.25 | 13.34 | 224 | 70.31 s |
| Arm, 4 CPUs | Keruba | 50.04 | 227.41 | 0 | 394.62 s |
| x86-64, 1 CPU | Linux | 8.01 | 12.00 | 124 | 31.29 s |
| x86-64, 1 CPU | Keruba | 25.80 | 226.82 | 0 | 97.20 s |
| x86-64, 4 CPUs | Linux | 8.01 | 12.44 | 288 | 40.10 s |
| x86-64, 4 CPUs | Keruba | 25.80 | 221.20 | 8 | 98.64 s |

Across the four runs on each kernel, the virtual disk received
905.8 MiB of writes from Keruba and 49.6 MiB from Linux.
These totals measure the guest root disk over the same interval.
They include filesystem metadata, other programs and any
repeated writes to a block. They cannot tell how many bytes reached
the physical drives. RSS is the guest process’s resident memory.
Growth starts from the end of the eighth batch. The guest measured
time from the first batch through the last, excluding database
setup and the final integrity check. The host interval includes both.

## Workload checks

These runs used fresh copies of the same pristine Ubuntu images
and the same kernels as the [other comparisons](README.md). Each writer
completed 256 transactions and verified 768 reader snapshots. All 256
attempts to write while another worker held the lock returned
`SQLITE_BUSY` as expected. Every batch ended with one thread and the same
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
