# Native futex requeue

This probe drives `FUTEX_REQUEUE` and `FUTEX_CMP_REQUEUE` through `SYS_futex`
from native glibc threads on the [Ubuntu Base fixture](../threads/README.md).
It also checks the shared memfd mappings used by the shared-key case. Each
case runs in a fresh process. The checker requires the exact case names,
ordered observations, successful exits and a clean guest powerdown.

| Case | Check |
| --- | --- |
| 01 `requeue-arguments` | Empty queues and zero counts return zero. Compare uses the source word and reports `EAGAIN` on mismatch. Negative counts and misaligned addresses report `EINVAL`. Both futex words retain their original values. |
| 02 `private-counts` | Three waiters start on the source and a fourth starts on the destination. Compare mismatch and zero counts preserve the queues. A same-key requeue counts two moved waiters. A subsequent operation wakes one and moves one, returning two. Separate wakes account for the remaining source waiter, the moved waiter and the waiter already on the destination. |
| 03 `timed-bitset` | Two waiters move to the destination and retain disjoint wake masks. The mask that matches neither wakes zero and the matching mask wakes one. The timed waiter reports `ETIMEDOUT` at its original monotonic deadline and leaves the destination empty. |
| 04 `shared-aliases` | Two shared mappings of the same memfd provide distinct virtual addresses. Requeue through aliases of the same word counts the waiter. A second requeue moves it to another offset. The shared destination wake releases it through the other mapping, while the source wake and the private destination wake return zero. |
| 05 `shared-memfd` | Two writable shared aliases and `pread` and `pwrite` exchange bytes across a page boundary. `F_SEAL_FUTURE_WRITE` preserves the existing writers, rejects file writes and new writable shared mappings, and prevents promotion of a fresh read-only alias. `F_SEAL_WRITE` reports `EBUSY` until both writable aliases unmap. File reads still see the bytes after all mappings unmap, and a new read-only alias retains them after the descriptor closes. |

Each worker first waits on a staging word. The main thread issues non-waking
requeues for one waiter until the kernel reports a move. This establishes
enrollment on the intended source or destination queue without scheduler
delays as a readiness signal. The timed case uses an absolute clock checkpoint
only after both waits are enrolled, giving a reset deadline a different upper
bound from the original deadline. Enrollment and joins are bounded, and a
20-second alarm bounds each case.

## Recorded comparison

[Eight preserved boots](../results/thread-requeue-20261231/requeue.json)
cover Linux 6.12.121 and Keruba `2d9c8b9` at one and four CPUs on
AArch64 TCG and x86-64 KVM. All matched, including the three memfd
checkpoints. On our first attempt with a four-case probe at `b23135c`,
both one-CPU Keruba guests passed cases 01–03. Case 04 stopped at
`mmap` with `EOPNOTSUPP` before it could use the shared futex. We then
added [shared memfd support](../../docs/linux-storage.md#shared-memfd-mappings)
and a fifth case for file coherence, sealing and lifetime.

```sh
python3 -B compat/threads/record.py review --suite requeue
```

## Build the probe and fixture

Use the [pinned Debian Bookworm GCC and glibc inputs](../threads/build.py) and
cached Ubuntu Base assets.

```sh
out=target/integration/threads/requeue-five-dev
python3 -B compat/thread-requeue/build.py --fixtures --out "$out/fixtures"
```

The builder writes `pthread-arm64`, `pthread-amd64`, `arm64/root.img` and
`amd64/root.img` under `fixtures/`. To use caches from another checkout in a
detached worktree, build the binaries with that toolchain cache and use the
other checkout to stage the fixtures.

```sh
primary=/path/to/checkout-with-pinned-assets
out="$primary/target/integration/threads/requeue-five-dev"
python3 -B compat/thread-requeue/build.py \
    --toolchains "$primary/target/integration/amd64-20261231/ltp" --out "$out/fixtures"
python3 -B "$primary/compat/threads/base.py" create aarch64 \
    "$out/fixtures/arm64" --binary "$out/fixtures/pthread-arm64"
python3 -B "$primary/compat/threads/base.py" create x86_64 \
    "$out/fixtures/amd64" --binary "$out/fixtures/pthread-amd64"
```

## Run Linux controls and compare with Keruba

Pass `--kernel` if the pinned Linux 6.12.121 reference is installed outside the
runner's default path. For x86-64 TCG use `x86_64`, `amd64/root.img` and
`--accel tcg` with the pinned x86-64 `bzImage`.

```sh
out=target/integration/threads/requeue-five-dev
for cpus in 1 4; do
    python3 -B compat/threads/base.py run aarch64 linux "$out/fixtures/arm64/root.img" \
        "$out/linux-arm-$cpus" --cpus "$cpus" --cases 01 02 03 04 05
    python3 -B compat/thread-requeue/check.py "$out/linux-arm-$cpus"
done
```

For comparison, run a Keruba kernel built with `--network --server-root` using
the same CPUs, architecture, accelerator and fixture. Run the checker with the
Linux capture followed by the Keruba capture.

```sh
python3 -B compat/threads/base.py run aarch64 keruba "$out/fixtures/arm64/root.img" \
    "$out/keruba-arm-1" --cpus 1 --kernel "$KERNEL" --cases 01 02 03 04 05
python3 -B compat/thread-requeue/check.py "$out/linux-arm-1" "$out/keruba-arm-1"
```

Run the parser tests without a guest.

```sh
python3 -B -m unittest discover -s compat/thread-requeue -p 'test_*.py'
```
