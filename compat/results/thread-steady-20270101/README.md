# Repeated threaded SQLite service

This [systemd workload](../../threads/steady.md) keeps a single process
alive for 64 batches. Each uses four new threads and four independent
SQLite connections. One comparison comprises four boots. Linux and Keruba
write to separate copies of the same pristine Ubuntu Server root. Each
then reads its peer's database and journal on a fresh copy of the result.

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

## How to check the results

The VM runner inspected the private disk files again after the four
boots. The [offline checker](../../threads/steady_record.py) verifies the
archived report, portable launch commands, serial input hashes, consoles,
journal sequence, warning differences, build record and both disk
handoffs. It uses the same [warning reference](../thread-compression-20270101/references.json)
as the compression comparison. Host paths are replaced in launch commands
and Linux build identities are redacted in the saved consoles. The
original console digests are retained. Rerunning the actual disk check
requires the full images.

```sh
python3 -B compat/threads/steady_record.py
python3 -B -m unittest compat.threads.test_steady compat.threads.test_steady_record
```
