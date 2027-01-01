# Which disk reply was late?

The [four stopped Server boots](../README.md#where-the-four-boots-stopped)
each left one changed bit and its four checksum bytes. Is that enough
to tell which operation Keruba was waiting for?

## One x86-64 guest that names the request

We used the original one-CPU `203fcd0` build, its Ubuntu Server input
and the same QEMU executable on the same RAID10 host. The guest still
sees a writable VirtIO disk. Each run starts from a private, verified
and synced copy. A [small test device](../../../diagnostics/held_image.py)
can delay one reply after the host operation completes. Keruba has
two seconds to wait for a write and 30 seconds for a flush.

| First reply held | How long we held it | Outcome |
| --- | ---: | --- |
| [Write](4-write.json.gz) | 3 s | Keruba timed out on a 4 KiB write at sector zero after 2.000016 s. |
| [Flush](4-flush.json.gz) | 32 s | Keruba timed out on a flush after 30.000008 s. |
| [Flush](4-short.json.gz) | 4 s | Both compression workers finished. Shutdown and all five filesystem checks passed. |
| [None](4-control.json.gz) | 0 s | The same workload and filesystem checks passed. |

In the first case the host `pwrite` finished in about 0.028 ms.
In the second, `fsync` finished in about 65 ms. Both runs stopped before
any guest input. We compared all 2 GiB of each result to its starting
image and checked both resulting SHA-256 digests against the original
failed disk. **Both delays left exactly the same image.** The original
[console](../flush-x86_64-203fcd0/serial.bin) is how we know the earlier
boot was still waiting for a flush.

The time between `done_ns` and `reply_ns` measures time inside the
host callback after the backing operation. It excludes the rest of
QEMU's return path. A completed `pwrite` means the host accepted the
bytes. Durable storage may take longer. The backend can also receive
flushes from QEMU as it closes. The final counters describe backend
requests and cannot identify the guest operation that timed out.

These are controlled tests with different host I/O plumbing. They show
what a late reply can do. They do not establish what caused the earlier
delays, measure the reliability of the array or simulate a lost USB
connection.

## Three four-CPU kernels without the operation name

We repeated all four settings on the earlier kernels. The first two
columns of results are **expected mount refusals**. The last two
are **full application passes** followed by successful disk checks.

| Guest and planned work | 3 s after write | 32 s after flush | 4 s after flush | No added delay |
| --- | --- | --- | --- | --- |
| Arm `5858c7a`, read Linux's SQLite log | [Timeout](1-write.json.gz) | [Timeout](1-flush.json.gz) | [Passed](1-short.json.gz) | [Passed](1-control.json.gz) |
| x86-64 `5bdd9ab`, leave a SQLite log | [Timeout](2-write.json.gz) | [Timeout](2-flush.json.gz) | [Passed](2-short.json.gz) | [Passed](2-control.json.gz) |
| Arm `9facf89`, run Python threads | [Timeout](3-write.json.gz) | [Timeout](3-flush.json.gz) | [Passed](3-short.json.gz) | [Passed](3-control.json.gz) |

For each kernel, **both the complete console and the entire disk
matched the original failure with either long delay**. The console
ended at `Keruba boot refused ext4 errno 110`. We can identify the
delayed request in these new tests because the disk service recorded
it. The [three earlier runs](../README.md#three-four-cpu-timeouts)
lack that information.

The 16 runs included eight expected refusals and eight complete
workload passes. We [hashed all four original disks](original-disks.json)
again afterward. Each matched its recorded digest.
Each simulated timeout happened before userspace. These experiments
say nothing about writes during a later interruption.

## Reproduce a comparison

Use the original [starting points](../README.md#four-repeats-on-the-same-array).
The [runner](../../../diagnostics/mount_delay.py) checks the hashes of
the guest kernel, QEMU executable and starting disk against the original
records. It checks the QEMU command and planned input too. Supply a
new output path for each run and keep the host disk and guest copies
in a private directory with sufficient space. The backend in these runs
was nbdkit 1.42.2 with the Python plugin. It listens on a Unix socket
inside that private directory. It requires no network listener. The
runner uses the system `nbdkit` and `python` plugin by default, or
accepts absolute paths via `--nbdkit` and `--python-plugin`.

```sh
case_name=x86_64-203fcd0
for mode in write flush short control
do
    set -- "$case_name" "$mode" "$out/$case_name-$mode" \
        --cloud-run "$cloud" --kernel "$kernel"
    python3 -B compat/diagnostics/mount_delay.py "$@"
    python3 -B compat/diagnostics/mount_delay.py "$@" --review
done
```

For the four-CPU cases set `case_name` to `x86_64-5bdd9ab`,
`aarch64-9facf89` or `aarch64-5858c7a`. Only `aarch64-5858c7a`
needs the extra pair `--writer-disk "$linux_writer"` on both commands.
Use its retained Linux writer output. Each run makes its own copy.

The long delays require a root refusal before any console input,
the original stopped disk contents and the expected console. On
`203fcd0` the console must also name the operation and report the
shutdown error. A host timeout or normal boot fails that check.
The other two modes must pass the original workload, warning,
shutdown and disk checks. Only these two modes count as successful
boots.

We excluded earlier trials using QEMU's monitor to suspend a request.
Two setup attempts stopped before boot. In two others the monitor
itself stopped responding while a request was suspended. Those trials
could not measure a controlled delay. This method times both operations
outside the monitor.

The [offline checks](../../../diagnostics/test_mount_repeat.py) replay
the saved traces, console comparisons and workloads. The launch records
use placeholders for host paths. Rechecking every byte of the disks
requires the private originals and test copies.

```sh
python3 -B -m unittest compat.diagnostics.test_mount_delay compat.diagnostics.test_mount_repeat
```
