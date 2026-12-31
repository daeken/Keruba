# Native pthread process and signal behavior

The probe exercises native glibc threads on the Ubuntu Base fixture used
by the [original pthread cases](../threads/README.md). Each case starts
a fresh process. The checker requires the exact case name, two ordered
steps, a successful exit and a clean guest powerdown.

| Case | Check |
| --- | --- |
| 01 `fork-sibling-wait` | The leader joins the worker that called `fork` while the child and a sibling remain live. The sibling's first `waitpid(WNOHANG)` reports the child as running. The child then checks its own PID and TID and its parent PID, and the sibling reaps its verified exit status. |
| 02 `exec-signal-state` | A nonleader execs with a live sibling and a pending blocked `SIGUSR1`. The replacement is the only reported thread and retains the process and parent PID. It consumes the pending signal, keeps both blocked signals in its mask, resets the caught disposition and preserves the ignored one. |
| 03 `signal-shared-pending` | A worker queues `SIGUSR1` with `kill(getpid(), SIGUSR1)` while every thread blocks it. The sender and leader both observe the pending signal. A different worker consumes it via `sigtimedwait`, checks the sender PID and `SI_USER`, and clears the shared pending bit. |
| 04 `futex-eintr` | A thread-directed `SIGUSR1` with a handler installed without `SA_RESTART` interrupts `FUTEX_WAIT_PRIVATE`. The waiter checks that its handler ran, the syscall returned `EINTR`, and the futex word stayed zero. |
| 05 `proc-thread-slots` | In each of 12 batches, eight concurrent workers have distinct live TIDs and share the same process and parent identity. Both the leader and a worker read `Threads: 9` from `/proc/self/status`. Each batch joins and returns to `Threads: 1`. |

Semaphores and the fork pipe gate the observations. Case 04 retries
signal delivery when it may have preceded futex entry. Case 05 allows
bounded time for procfs to reflect exit after a join. Each worker uses a
128 KiB stack, and a 20-second alarm bounds each case.

## Replay the saved boots

[Eight boots](../results/thread-process-20261231/process.json) passed
on Linux 6.12.121 and Keruba `71023b0`. Both systems ran at one and
four CPUs on AArch64 TCG and x86-64 KVM. From the repository root,
recheck the recorded serial streams without QEMU or disk images.

```sh
python3 -B compat/threads/record.py review --suite process
```

## Build the probe and fixture

Use the cached Debian Bookworm GCC 12.2.0 and glibc 2.36 development inputs
pinned by the [original builder](../threads/build.py). The compiler uses
the pinned offline Docker images. The resulting native PIE uses the
Ubuntu guest's loader and glibc.

From a checkout with the offline caches at their default paths:

```sh
out=target/integration/threads/thread-process-dev
python3 -B compat/thread-process/build.py --fixtures --out "$out/fixtures"
```

The builder writes `pthread-arm64`, `pthread-amd64`, `arm64/root.img` and
`amd64/root.img` under `fixtures/`. Pass `arm64` or `amd64` for one
architecture. In a detached worktree with the caches in another checkout,
pass `--toolchains` and build the fixtures from the checkout that holds the
cached Base archives:

```sh
primary=/path/to/checkout-with-pinned-assets
out="$primary/target/integration/threads/thread-process-dev"
python3 -B compat/thread-process/build.py \
    --toolchains "$primary/target/integration/amd64-20261231/ltp" --out "$out/fixtures"
python3 -B "$primary/compat/threads/base.py" create aarch64 \
    "$out/fixtures/arm64" --binary "$out/fixtures/pthread-arm64"
python3 -B "$primary/compat/threads/base.py" create x86_64 \
    "$out/fixtures/amd64" --binary "$out/fixtures/pthread-amd64"
```

## Run and check the pair

Use a prebuilt Keruba kernel with `--network --server-root`. These
commands boot with one AArch64 vCPU. For a four-CPU comparison change
`--cpus` in both commands. For x86-64 use `x86_64`, `amd64/root.img` and
the matching PVH kernel. Use the same accelerator on both sides.

```sh
out=target/integration/threads/thread-process-dev
python3 -B compat/threads/base.py run aarch64 linux "$out/fixtures/arm64/root.img" \
    "$out/linux-arm-1" --cpus 1 --cases 01 02 03 04 05
python3 -B compat/threads/base.py run aarch64 keruba "$out/fixtures/arm64/root.img" \
    "$out/keruba-arm-1" --cpus 1 --kernel "$KERNEL" --cases 01 02 03 04 05
python3 -B compat/thread-process/check.py "$out/linux-arm-1" "$out/keruba-arm-1"
```

The runner accepts `--kernel` for the pinned Linux 6.12.121 image if it
is installed outside the default path. Pass a single Linux capture to
`check.py` to validate that control on its own. Run the host parser tests
from the repository root:

```sh
python3 -B -m unittest discover -s compat/thread-process -p 'test_*.py'
```
