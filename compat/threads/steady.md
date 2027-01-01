# Repeated SQLite work in one service

The [short pool test](README.md#threaded-sqlite-service) runs three
batches per process. Here a single systemd service stays alive through
64 batches. It creates and joins 256 Python workers, four at a time.
It has the same [SQLite worker](pool_guest.py) and runs from the same
Ubuntu Server image. Run this comparison separately from the combined
thread tests.

Each writer holds its lock while the next writer tries to acquire it.
That attempt must return `SQLITE_BUSY`. The three readers keep their old
snapshots after the commit. They then end their transactions and check
the new contents. Each committed row includes its sequence, worker
number and message. A parent checks all rows, truncates the WAL with a
checkpoint and collects the next sample.

After **each** batch the [guest](steady_guest.py) checks for a single
surviving thread and the exact set of open descriptor numbers from
startup. The journal records each row count, descriptor count and
`VmRSS` sample. After batch eight, every sample must stay within 4 MiB
above that batch's value. This fixed allowance helps catch growth in
a single run. It cannot rule out smaller leaks. The elapsed time includes
thread creation, database work, joins, checks and journal output.

The service and a fresh reader check all 256 rows and run
`PRAGMA integrity_check`. After a clean shutdown the other kernel boots
a copy of that disk. It must return the same 66 journal entries from
the previous boot and read the same data. Each run includes Linux and
Keruba as writers and as readers. The console checker also requires
working systemd, the expected warning set, clean exit and an offline
filesystem check on every disk.

## Run a comparison

Retain the [paired Server run](../ubuntu/cloud.md) with both CPU counts.
Choose a fresh output path and a standard Server image. The host needs
room for four private disk copies per invocation. Set `cpus` to `1` or
`4` and repeat for both architectures.

```sh
set -- "$out" --cloud-run "$cloud" --kernel "$kernel" --cpus "$cpus"
python3 -B compat/threads/steady.py "$@"
python3 -B compat/threads/steady.py "$@" --review
python3 -B -m unittest compat.threads.test_steady
```

For a separate timing run add `--block-latency` to both commands.
In both modes the host calls `fsync` on the verified private copy
before boot. The monitor starts after this step, so time spent writing
the copy does not consume its connection timeout.
[The QEMU observer](../diagnostics/block_latency.py) pauses the guest
before its first instruction and collects per-device read, write and
flush histograms at shutdown. These cover the entire boot. They do
not identify which process issued a request. A boot with missing
samples or QEMU diagnostics cannot pass.

All modes use the [offline firmware timer setting](../ubuntu/service.md#offline-thread-comparisons).
The original three-batch program, fixtures and recorded results are unchanged.

## Count requests while the service runs

Use `--service-interval` on a fresh comparison and its review. This
includes the whole-boot measurement. A [second QEMU monitor](service_interval.py)
in each writer's private directory reads the root disk counters twice.
It reads them at the prompt before the host sends
`systemctl start keruba-steady.service`, and again when that command
returns successfully, before the host asks journald to sync. The
service uses `Type=oneshot` so systemd waits for the Python program.
Neither reading pauses the guest. The guest commands, disks, service,
timers and deadlines are the same as in the other comparisons.

The reviewer matches both prompts to the saved console, command
sequence, launch and virtual disk. For every operation, each latency
bin must grow or stay constant through both samples and shutdown.
The elapsed times must fit the observed bins. The reported counts
cover requests **completed** between the two readings. A request
can start before the first reading. Work queued by the service could
also finish after the second one. Systemd and other processes can
use the disk during the same interval. The monitors measure all 64
batches together. This extra pair of samples runs only on the two
writer boots. It cannot isolate SQLite, count journal transactions or
measure CPU speed.
