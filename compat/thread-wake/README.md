# Private futex wake on protected pages

This native glibc probe uses `SYS_futex` with page-aligned 32-bit words in
anonymous mappings created by the case. Linux resolves a private wake from
the calling address space and word address. A wait also reads the word.
The non-private control uses a shared anonymous mapping.

| Case | Expected observation |
| --- | --- |
| 01 `private-wake-protected` | `FUTEX_WAKE_PRIVATE` and `FUTEX_WAKE_BITSET_PRIVATE` return zero on a `PROT_NONE` private page with an empty queue. |
| 02 `private-wait-protected` | `FUTEX_WAIT_BITSET_PRIVATE` returns `EFAULT` on that protection and `EAGAIN` for a mismatched value after access is restored. |
| 03 `shared-wake-protected` | `FUTEX_WAKE` and `FUTEX_WAKE_BITSET` return `EFAULT` on a `PROT_NONE` shared page and zero after access is restored. |
| 04 `private-requeue-protected` | A private requeue moves one waiter to a protected destination. The source queue is empty. A private wake releases the waiter through the destination, which remains protected until the thread joins. |
| 05 `private-bitset-protected` | After private requeue to a protected page, a disjoint private wake mask releases zero waiters. A matching mask releases one, and the waiter returns successfully. |
| 06 `private-wake-restored` | After restoring a private word to read-write, a new waiter queues on it and a private wake releases it. |

Each case runs in its own process. For cases 04 and 05, a requeue count of
one establishes enrollment and transfer. Case 06 uses the wake count to
confirm enrollment and release. The waiter uses an absolute monotonic
deadline. The caller uses the same deadline for retries, a timed join,
and a 20-second process watchdog. Mapped words are inspected in userspace
only when read-write.

## Recorded comparison

At `e025172` Keruba returned `EFAULT` in cases 01, 04 and 05 in
[all four runs](../results/thread-wake-20270101/initial.json).
At `91cf068`, [all six cases](../results/thread-wake-20270101/wake.json)
matched Linux 6.12.121 on AArch64 TCG and x86-64 KVM with one and four
CPUs. The probe, root disk and QEMU settings are unchanged for each pair.
Recheck the original failures and the eight matching boots with
`python3 -B -m unittest compat.threads.test_wake`.

## Requeue and CPU placement

The [reference captures](../results/thread-wake-placement-20270101/reference/README.md)
include a four-CPU x86-64 KVM run where Linux passed the move and the
disjoint wake in case 05, then returned zero to the matching wake.
In three more Linux boots we repeated case 05 with and without logging
inside the wait interval. The matching wake missed 217 times in 3,000
unrestricted trials. In each miss a wake instead found the waiter on the
original word. More than five seconds remained on the timeout. Both
logging schedules exhibited this behavior. The original run did not
record the waiter's final location, so its cause remains uncertain.

In 3,000 more trials with both participants on CPU 0 the destination wake
always returned one. The current test uses this placement for cases 04
and 05 only. It checks the caller and waiter masks, the empty source
queue, both mask results in 05, the exact wake count, join and final
empty queue. The guests still boot with one and four CPUs. The separate
[affinity tests](../thread-affinity/README.md) exercise migration.

All eight [new boots](../results/thread-wake-placement-20270101/wake-placed.json)
matched at `6760b70`. One four-CPU Keruba boot collected PID 1 while
its BusyBox child powered off. The [shutdown check](../threads/README.md#checking-shutdown)
requires the returning thread ID and all three parked workers.
Run `python3 -B compat/threads/record.py review --suite wake-placed`
to recheck the captures and placement. The earlier unbound run is
still available as `--suite wake`.

## Build and run

Use the [cached native toolchains and disk inputs](../threads/fixtures.md).
From the repository root, build the glibc binaries and
Ubuntu Base fixtures from the repository root.

```sh
out=target/integration/threads/thread-wake-run
python3 -B compat/threads/build.py --probe wake --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64
do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" \
        --binary "$out/fixtures/pthread-$deb"
done
```

Run the Linux 6.12.121 reference and Keruba with the same fixture. Set
`arch` and `deb` to `aarch64` and `arm64`, or to `x86_64` and `amd64`.
Set `KERNEL` to the matching Keruba Server image.

```sh
for cpus in 1 4
do
    python3 -B compat/threads/base.py run "$arch" linux "$out/fixtures/$deb/root.img" \
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B compat/thread-wake/check.py \
        "$out/linux-$deb-$cpus/serial.bin" "$out/keruba-$deb-$cpus/serial.bin"
done
```

The shared runner checks guest exit statuses and shutdown. The offline
checker checks the exact observation markers and accepts `--cases` for
a subset in the order it ran. To run the marker checks on synthetic output:

```sh
python3 -B -m unittest discover -s compat/thread-wake -p 'test_*.py'
```
