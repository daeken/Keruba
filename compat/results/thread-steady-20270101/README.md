# Repeated threaded SQLite service

This [systemd workload](../../threads/steady.md) keeps a single process
alive for 64 batches. Each uses four new threads and four independent
SQLite connections. One comparison comprises four boots. Linux and Keruba
write to separate copies of the same pristine Ubuntu Server root. Each
then reads its peer's database and journal on a fresh copy of the result.

For a [separate comparison](interval.md) we sampled the disk just before
and after the service ran. The full-boot counts below come from the
original measurements.

## First run

[Four x86-64 KVM boots](ram-plain-x4.json.gz) used four vCPUs, a
RAM-backed host filesystem, Linux 6.12.121 and a standard Keruba Server
build at [`b216ca6`](https://github.com/daeken/Keruba/commit/b216ca653d723b669ceb95b967569652843e1aa5).
There was no QEMU latency monitor on these boots. Each kernel completed
256 transactions, 256 checks for a busy writer and 768 checks that readers
kept their old snapshots. Both had three open descriptors at startup and
the same set after each batch. The reader on the next boot checked all
256 rows and all 66 journal messages in both directions.

| Writer | RSS at batch 8 | Maximum after warm-up | RSS at batch 64 | Work interval |
| --- | ---: | ---: | ---: | ---: |
| Linux | 18,204 KiB | 18,412 KiB | 18,412 KiB | 5.83 s |
| Keruba | 29,500 KiB | 29,500 KiB | 29,500 KiB | 28.45 s |

These are individual observations under shared host load. The time
includes starting workers, checking results and truncating the write-ahead
log at the end of every batch. RSS comes from each kernel's own
`/proc/self/status`. Neither a small change nor a flat series rules
out leaks. A host RAM disk does not test persistence after power loss.

## Disk-backed comparisons

We ran 32 boots on the same host's local RAID10 array. In each group of
four, Linux and Keruba wrote their own database and each read the other
kernel's data and journal after a clean shutdown. The test used
[the same guest code](../../threads/steady.md) for every row.
All 16 writers returned to one thread and their original three
descriptors at the end of every batch. All 16 handoffs preserved
the 256 committed rows and the 66 journal entries. Every private disk
passed its offline filesystem checks.

We excluded [one earlier Arm attempt](monitor/README.md) after
the guest shut down but QEMU stayed open. Neither reader ran.
The table uses a complete run on fresh copies after the monitor
started waiting for confirmation of its quit request.

### Service time and memory

| Machine | Disk timing | Linux time | Linux growth | Keruba time | Keruba growth |
| --- | --- | ---: | ---: | ---: | ---: |
| [x86-64, 4 CPUs](raid-plain-x4.json.gz) | Off | 53.97 s | 236 KiB | 85.03 s | 0 KiB |
| [x86-64, 4 CPUs](raid-timed-x4.json.gz) | On | 36.21 s | 344 KiB | 110.52 s | 76 KiB |
| [x86-64, 1 CPU](raid-timed-x1.json.gz) | On | 40.21 s | 152 KiB | 86.12 s | 0 KiB |
| [x86-64, 1 CPU](raid-plain-x1.json.gz) | Off | 60.51 s | 180 KiB | 167.86 s | 8 KiB |
| [Arm, 1 CPU](raid-plain-a1.json.gz) | Off | 46.49 s | 264 KiB | 316.66 s | 0 KiB |
| [Arm, 1 CPU](raid-timed-a1.json.gz) | On | 46.24 s | 252 KiB | 280.81 s | 0 KiB |
| [Arm, 4 CPUs](raid-timed-a4.json.gz) | On | 64.63 s | 240 KiB | 384.18 s | 0 KiB |
| [Arm, 4 CPUs](raid-plain-a4.json.gz) | Off | 62.51 s | 244 KiB | 381.49 s | 0 KiB |

The times come from inside each writer. They include the worker
threads and SQLite checks. Boot, shutdown and the next kernel's
readback are outside this interval. Growth is the largest resident
size from batch 8 onward minus the batch 8 reading. Each kernel
supplied its own measurements. The largest rise was 344 KiB
on Linux and 76 KiB on Keruba. The test allows at most 4,096 KiB.
A larger run could still expose a leak.

These are single observations on a shared host. The timed runs add
a QEMU monitor. The other runs use the standard launch. All use a
fresh private copy and [sync it before boot](../../ubuntu/cloud.md).
The measurements do not establish a speedup or the cost of the
monitor.

### Virtual disk activity

The [monitor](../../diagnostics/block_latency.py) counted requests over
all 16 timed boots, including the readers. Other services also ran
on these disks, so we cannot attribute the requests to SQLite alone.

| Request | Completions | At least 1 second | Slowest nonempty interval |
| --- | ---: | ---: | --- |
| Read | 189,674 | 0 | 10–100 ms |
| Write | 152,330 | 0 | 10–100 ms |
| Flush | 25,749 | 0 | 100 ms–1 s |

### Flushes per boot

Each row contains four full boots, in the order used by the test.
The first two run the writers. The last two check the disk made by
the other kernel. A flush request tells the device to make earlier
writes durable.

| Machine | Linux writer | Keruba writer | Keruba reader | Linux reader |
| --- | ---: | ---: | ---: | ---: |
| [x86-64, 4 CPUs](raid-timed-x4.json.gz) | 944 | 5,121 | 156 | 40 |
| [x86-64, 1 CPU](raid-timed-x1.json.gz) | 868 | 5,104 | 155 | 34 |
| [Arm, 1 CPU](raid-timed-a1.json.gz) | 932 | 5,364 | 298 | 58 |
| [Arm, 4 CPUs](raid-timed-a4.json.gz) | 947 | 5,398 | 275 | 55 |

Keruba's [ext4 journal](../../../kernel/linux/src/ext4/journal/commit/order.rs)
uses five flushes to publish a nonempty transaction. It flushes the
payload, the active header, the commit marker, the home blocks and
the empty header in order. The two
[header writes](../../../kernel/linux/src/ext4/journal.rs) include
their own flushes in that count. The
[ordering proof](../../../verification/journal-order/README.md)
checks the prerequisites for each step. These whole-boot counters
cannot tell how many transactions each process caused or which
flushes accounted for most of the elapsed time.

## Test inputs

We used x86-64 KVM and AArch64 TCG on one Linux host. All runs used
the standard Server kernel at [`b216ca6`](https://github.com/daeken/Keruba/commit/b216ca653d723b669ceb95b967569652843e1aa5).
The [Arm](../thread-gate-b216ca6/aarch64.json) and
[x86-64](../thread-gate-b216ca6/x86_64.json) reports identify the
same QEMU binaries, Linux kernels, Keruba kernels and original Ubuntu
disks. The [host tests](../../threads/test_steady_record.py) compare
all four hashes in each run. The two Python files sent to the guest
are identical across these runner revisions.

| Group | VM runner | Boots | Storage |
| --- | --- | ---: | --- |
| First x86-64 run | [`67d4af4`](https://github.com/daeken/Keruba/blob/67d4af4e43fc462055dce296cc540a9ac8074ad8/compat/threads/steady.py) | 4 | RAM disk |
| Standard and original timed boots | [`3b2f250`](https://github.com/daeken/Keruba/blob/3b2f25071c314426f26f846bf5c0e22077bfd192/compat/threads/steady.py) | 28 | RAID10 |
| Final timed Arm runs, four CPUs | [`e2c3f4c`](https://github.com/daeken/Keruba/blob/e2c3f4c66b522cacb4bc70c2256b45f3c7982bb6/compat/diagnostics/block_latency.py) | 4 | RAID10 |
| [Service interval](interval.md) | [`d7fe7bd`](https://github.com/daeken/Keruba/blob/d7fe7bd07c1df8a6a90d9978fe2dd691862ce482/compat/threads/steady.py) | 16 | RAID10 |

## How to check the results

The VM runner inspected the private disk files again after each group
of four boots. The [offline checker](../../threads/steady_record.py) verifies the
archived report, portable launch commands, serial input hashes, consoles,
journal sequence, warning differences, build record and both disk
handoffs. It uses the same [warning reference](../thread-compression-20270101/references.json)
as the compression comparison. Host paths are replaced in launch commands
and Linux build identities are redacted in the saved consoles. The
original console digests are retained. Rerunning the actual disk check
requires the full images.

```sh
python3 -B compat/threads/steady_record.py
python3 -B -m unittest compat.threads.test_steady compat.threads.test_steady_record compat.threads.test_service_interval
```
