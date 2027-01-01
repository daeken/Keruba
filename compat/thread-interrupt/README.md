# Signals during a futex wait

If a signal handler interrupts a thread blocked on a futex, a caller
can tell whether the kernel tried the operation again. The main thread
first moves a waiter onto a second word using `FUTEX_REQUEUE_PRIVATE`
with zero wakes. Only after the move succeeds does it send `SIGUSR1`
to that thread. There is no sleep to guess when the target is ready.

When the caller expects an error, the main thread changes the original
word before sending the signal. A restart now finds the wrong value
and returns `EAGAIN`. An interrupted call returns `EINTR`. In the two
successful restart cases the word stays unchanged. A second requeue
must find a waiter on the original word again. Each case checks that
the handler ran on the waiting thread, joins it and checks all three
queues for leftover waiters.

| Case | Handler | Required result |
| --- | --- | --- |
| 01 `wait-interrupt` | Ordinary | Untimed wait returns `EINTR` |
| 02 `wait-recheck` | `SA_RESTART` | Untimed wait checks the changed word and returns `EAGAIN` |
| 03 `wait-restart` | `SA_RESTART` | Untimed wait re-enters and a matching wake releases it |
| 04 `bitset-restart` | `SA_RESTART` | A disjoint mask leaves the restarted waiter queued, then a matching mask wakes it |
| 05 `relative-interrupt` | `SA_RESTART` | A relative timeout gives `EINTR` |
| 06 `monotonic-interrupt` | `SA_RESTART` | An absolute monotonic deadline gives `EINTR` |
| 07 `realtime-interrupt` | `SA_RESTART` | An absolute realtime deadline gives `EINTR` |

## Recorded comparison

At `51754dc` the [first Keruba boots](../results/thread-interrupt-20270101/initial.json)
returned `EAGAIN` in 06 and 07 on both architectures with one and four
CPUs. At `6760b70` the kernel uses the presence of a deadline to decide
whether a wait can restart. [All eight paired boots](../results/thread-interrupt-20270101/interrupt.json)
matched Linux 6.12.121 with the same Ubuntu Base disks, on AArch64 TCG
and x86-64 KVM. The [cancellation proof](../../verification/futex-wake/README.md)
checks that decision on the registered wait. The guest comparison
exercises the signal frame and return to userspace.

Run `python3 -B -m unittest compat.threads.test_wake` to check the
earlier error codes as well as the successful boots.

## Build and run

Use the [cached native toolchains and disk inputs](../threads/fixtures.md).
From the repository root, build the glibc binaries and Ubuntu Base fixtures.

```sh
out=target/integration/threads/thread-interrupt-run
python3 -B compat/threads/build.py --probe interrupt --out "$out/fixtures"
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
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04 05 06 07
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05 06 07
    python3 -B compat/thread-interrupt/check.py \
        "$out/linux-$deb-$cpus/serial.bin" "$out/keruba-$deb-$cpus/serial.bin"
done
```

The fixture runner checks each case's exit status and guest shutdown.
The offline checker requires the expected markers in each case's
selected order. Pass `--cases` to check a subset.

```sh
python3 -B -m unittest compat.threads.test_wake
```
