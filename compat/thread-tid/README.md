# Clear-child-TID on process and thread exit

Each case runs in a fresh process on the [Ubuntu Base fixture](../threads/README.md).
The parent or thread leader observes a word in a shared anonymous mapping.
All five cases [matched Linux 6.12.121](../results/thread-tid-20270101/tid.json)
at `e740d5b` on AArch64 and x86-64 with one and four CPUs. Each architecture
used the same glibc binary and disk across both kernels.

The [four earlier Keruba captures](../results/thread-tid-20270101/initial.json)
at `48db0b5` all failed cases 01 and 05. The parent observed zero in
case 01. In case 05, the requeued wait returned `ETIMEDOUT`. Cases
02 through 04 passed in those same boots. The [cleanup proof](../../verification/futex-wake/README.md#clearing-the-thread-id)
checks the decision to attempt a store and request a wake.

## Observations

| Case | Observation |
| --- | --- |
| 01 `tid-fork` | A fork child in its own address space calls `set_tid_address`, writes a nonzero marker and calls `_exit(74)`. The parent reaps the child and observes the marker. |
| 02 `tid-exec` | A fork child registers and writes the marker, then execs `/proc/self/exe`. The restarted program exits with status 75. The parent reaps it and observes the marker from before the exec. |
| 03 `tid-clone` | A `CLONE_VM` thread starts with `CLONE_PARENT_SETTID` and `CLONE_CHILD_CLEARTID`. The parent checks that the word contains the live worker's TID and observes zero after the worker returns. |
| 04 `tid-set` | A `CLONE_VM` thread registers the marker word with `set_tid_address`. The syscall returns its TID. The parent observes zero after the worker returns. |
| 05 `tid-readonly` | A worker transfers a queued futex waiter onto its clear-TID word in a read-only shared mapping. The worker exits. The waiter wakes and sees the original marker. |

The fork cases exercise Linux's rule for a task that is the sole user of its
address space, even when another process maps the same shared word. In
cases 03 and 04, the leader remains live in the shared address space and a futex
gate holds the worker until the leader checks the initial word. The leader uses
shared `FUTEX_WAIT` with a ten-second monotonic deadline and handles a worker
that finishes before the wait queues. A queued wait must complete before the
deadline. A run where the worker exits first verifies the cleared word and may
return `EAGAIN` directly. Case 05 requires a wake even when
the write cannot change the word. Its ten-second wait can succeed only if
the worker transferred the waiter before exiting. The clone callbacks use raw syscalls and atomic
accesses because they inherit the parent's TLS. The worker stack and mapping
stay live through process exit.

## Replay saved results

From the repository root, review the eight paired captures and verify
that the earlier Keruba runs still fail in the two recorded cases.

```sh
python3 -B compat/threads/record.py review --suite tid
python3 -B -m unittest compat.threads.test_tid
```

## Build and run

Use the [cached native toolchains and disk inputs](../threads/fixtures.md).
Build the glibc binaries and Ubuntu Base fixtures in a new directory.

```sh
out=target/integration/threads/thread-tid-run
python3 -B compat/threads/build.py --probe tid --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64
do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" \
        --binary "$out/fixtures/pthread-$deb"
done
```

Run Linux and Keruba with the same fixture on each architecture at one and
four vCPUs. Set `arch` and `deb` to `aarch64` and `arm64`, or to `x86_64`
and `amd64`. Set `KERNEL` to the matching Keruba Server image. Pass
`--kernel` to the Linux command if the pinned Linux reference is outside
its default location.

```sh
out=target/integration/threads/thread-tid-run
for cpus in 1 4
do
    python3 -B compat/threads/base.py run "$arch" linux "$out/fixtures/$deb/root.img" \
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04 05
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05
    python3 -B compat/thread-tid/check.py "$out/linux-$deb-$cpus" "$out/keruba-$deb-$cpus"
done
```

The checker validates the selected case order, exact observation markers, exit
statuses and clean shutdown. Paired captures must use identical fixture and
QEMU digests and machine options. Pass a single Linux capture to check the
reference on its own.

```sh
python3 -B -m unittest discover -s compat/thread-tid -p 'test_*.py'
```
