# VirtIO block wait captures

The [block wait archive](../results/diagnostics-block-wait-20270101.json)
contains 20 Ubuntu Base boots on AArch64 TCG and x86-64 KVM, each with
one or four vCPUs. The first run (`wait0`, at `e106a85`) predates the
timeout report. The second (`wait1`, at `368ce14`) includes it.

- At 1024 B/s read, both revisions refused the ext4 root with errno
  110 before starting init. `wait1` then printed the read timeout and
  disk shutdown errno 110.
- At 1024 B/s write, both revisions passed case `01` (`clone3-fork`)
  before reporting an I/O error from `mount` and disk shutdown
  errno 5. `wait1` included the write timeout before the terminal
  offline-check warning.
- The four unthrottled `wait1` controls passed exactly case `01`
  and printed `Keruba power down`.

Each `wait1` timeout reported a 2-second allowance and an elapsed
time at or above it. QEMU returned status 0 with empty stderr for every
run. These captures document the injected-delay behavior. The three
early Ubuntu Server timeouts and a later flush timeout
[remain unexplained](../results/thread-mount-rejected-20270101/README.md#four-repeats-on-the-same-array).

## Replaying and collecting

Run `python3 -B -m unittest discover -s compat/diagnostics -p test_block_wait.py`
from the repository root to check the captures offline.

To collect a boot, use `command` in [`compat/threads/base.py`](../threads/base.py)
with case `01` and the appropriate kernel. Start each run from a fresh,
writable, private 256 MiB copy in `/dev/shm` of the architecture's
[Ubuntu Base `clone3.img`](../threads/fixtures.md). Verify the copy's SHA-256 against
`CLONE3.inputs` in [`compat/threads/record.py`](../threads/record.py).
For a throttled run, add a `delay` throttle group before `-blockdev`
and wrap the raw node's file child in the throttle filter. Set
`x-bps-read=1024` or `x-bps-write=1024` as shown in the archived launch.
For controls, use the base command directly.

Save serial stdout, QEMU stderr and the exit status separately. The
archive stores their ASCII bytes, including line endings, with SHA-256
digests. Its launch arguments replace the QEMU executable, kernel,
private root image and RNG device paths with `$QEMU`, `$KERNEL`,
`$ROOT` and `$RNG`.

## Measuring completed requests on Server

The [four Server timing trials](../results/thread-mount-rejected-20270101/README.md#timing-the-virtual-disk)
use a separate host observer and the original guest kernels. Add
`--block-latency` to collection and review in
[`mount_repeat.py`](mount_repeat.py). QEMU waits for the observer
before the guest runs and pauses again on shutdown. The observer
collects device-wide read, write and flush histograms. A histogram
has no entry for an unfinished operation and no timestamp for any
single request.

```sh
python3 -B -m unittest compat.diagnostics.test_block_latency compat.diagnostics.test_mount_repeat
```
