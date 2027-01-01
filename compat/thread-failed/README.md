# Pthread state after failed exec

Each case starts a fresh glibc process in the [Ubuntu Base fixture](../threads/README.md).
The missing-image cases use a path checked for `ENOENT` before the call.
The malformed-image case creates a temporary file in the fixture's working
directory, marks it executable, and closes its writable descriptor before
calling `execve`.

| Case | Expected observation |
| --- | --- |
| 01 `worker-missing-exec` | A nonleader's `execve` returns `ENOENT` and leaves its PID, TID and parent PID intact. The original leader wakes from its private futex queue and joins the worker. |
| 02 `leader-missing-exec` | The leader keeps its identity and anonymous mapping after `ENOENT`. It creates and joins a new pthread while the original sibling remains parked. Both threads exchange values through the existing mapping. |
| 03 `malformed-exec` | An executable file with unrecognized contents returns `ENOEXEC`. The worker keeps its TID, TLS value, signal mask and blocked pending signal. The leader keeps its own TLS value and mask, and both threads see the installed signal disposition. |
| 04 `failed-exec-pipe` | Following `ENOENT`, ordinary and close-on-exec aliases of a pipe writer retain their flags and still send bytes. The leader sees `EAGAIN` while the last writer remains open and EOF after closing it. |
| 05 `failed-then-successful-exec` | The same nonleader first gets `ENOENT`, then successfully execs `/proc/self/exe` while the original leader is parked. The replacement has the original PID as its TID, starts with fresh TLS, reads an inherited byte and sees EOF after the close-on-exec writer closes. |

Cases 01, 02 and 05 establish enrollment by requeueing one private futex
waiter from a source word to a destination with zero wakes. Cases 01 and
02 require a wake count of one on the destination and a successful return
from the wait. Case 05 keeps the waiter parked through the successful
exec. Waits and enrollment use absolute monotonic deadlines. Joins are
timed, and a 20-second process alarm bounds each case.

## Recorded comparison

[All eight boots](../results/thread-failed-20270101/failed.json) matched
at `51754dc`, using AArch64 TCG and x86-64 KVM with one and four CPUs.
To check the retained launches, exact steps, exit statuses and shutdowns,
run `python3 -B compat/threads/record.py review --suite failed`.

## Build and run

Use the [cached native toolchains and disk inputs](../threads/fixtures.md).
From the repository root, build the glibc binaries and Ubuntu Base fixtures.

```sh
out=target/integration/threads/thread-failed-run
python3 -B compat/threads/build.py --probe failed --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64
do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" \
        --binary "$out/fixtures/pthread-$deb"
done
```

Use the same fixture for Linux 6.12.121 and Keruba. Set `arch` and `deb`
to `aarch64` and `arm64`, or to `x86_64` and `amd64`. Set `KERNEL` to the
matching Keruba Server image.

```sh
for cpus in 1 4
do
    python3 -B compat/threads/base.py run "$arch" linux "$out/fixtures/$deb/root.img" \
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04 05
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05
    python3 -B compat/thread-failed/check.py \
        "$out/linux-$deb-$cpus/serial.bin" "$out/keruba-$deb-$cpus/serial.bin"
done
```

The fixture runner checks each case's exit status and guest shutdown.
The offline checker requires the expected markers in each case's
selected order. Pass `--cases` to check a subset.

```sh
python3 -B -m unittest discover -s compat/thread-failed -p 'test_*.py'
```
