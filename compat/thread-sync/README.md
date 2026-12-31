# Native pthread synchronization

This native probe runs seven cases against glibc on the same Ubuntu
Base disk used by the [original thread checks](../threads/README.md). Each
case runs in a fresh process. The serial checker requires its exact case
name, two ordered step messages, a successful exit, and clean powerdown.

| Case | Check |
| --- | --- |
| 01 `once-contention` | The initializer waits at a gate while two peers reach their `pthread_once` call sites. All callers observe the initialized value, and a later call leaves the execution count at one. |
| 02 `barrier-generations` | Four participants exchange private slot values through 24 generations. A second barrier protects each read phase from the next generation. All 48 barrier rounds elect one serial participant. |
| 03 `rwlock-transfer` | Two readers hold the lock concurrently and exclude a writer. Releasing both lets the writer publish its value to a subsequent reader. |
| 04 `semaphore-timed` | One `sem_post` supplies a token to a timed waiter. A subsequent empty wait returns `ETIMEDOUT` at or after its deadline. A posted token can then be consumed with that expired deadline. |
| 05 `condition-broadcast` | Three mutex-protected waiters observe each of three successive predicate updates after a shared condition broadcast. |
| 06 `sigwait-directed` | Two workers inherit the same blocked signal set. `pthread_kill` directs a distinct signal to each, and each receives its own signal via `sigwait`. |
| 07 `process-shared` | A forked child exchanges a value with its parent in anonymous shared memory using process-shared semaphores and an error-checking process-shared mutex. The parent also verifies the child's exit status. |

Semaphore handshakes and mutex predicates order the cases. The once gate
checks that the peers reach the call sites while the initializer is held.
The case does not inspect the libc-internal wait state. APIs with timed
forms use six-second absolute deadlines. A 20-second process alarm bounds
`pthread_once`, barriers and `sigwait`, which have no timed form used here.
The semaphore timeout case deliberately waits on an empty semaphore for a
25 ms deadline. The probe uses no sleeps for event ordering. Each worker
uses a 128 KiB thread stack.

## Replay the saved boots

[All eight boots](../results/thread-sync-20261231/sync.json) passed on
Linux 6.12.121 and Keruba `71023b0` at one and four CPUs on AArch64
and x86-64. From the repository root, verify the retained serial bytes,
step messages, exit statuses and paired payloads without QEMU or the disks.

```sh
python3 -B compat/threads/record.py review --suite sync
```

## Build the native probes and fixtures

Use the cached Debian Bookworm GCC 12.2.0 and glibc 2.36 development inputs
pinned by the [original builder](../threads/build.py). The compiler runs
in the pinned offline Docker images. The native PIE uses the Ubuntu guest's
loader and glibc. The Base fixture uses the pinned Ubuntu Base 26.04.1
archive and native static BusyBox for its boot shell.

From a checkout with those assets cached at their default paths:

```sh
out=target/integration/threads/thread-sync-dev/fixtures
python3 -B compat/thread-sync/build.py --fixtures --out "$out"
```

The outputs are `pthread-arm64`, `pthread-amd64`, and the `arm64/root.img`
and `amd64/root.img` fixtures. `build.py` takes `arm64` or `amd64` to build
only one architecture. Use `--toolchains` for a cached toolchain directory
elsewhere. In a detached worktree that lacks the amd64 Base archive under
its own `target/`, compile without `--fixtures`. Use the checkout containing
the pinned archives to run the existing Base creator against the new
executables:

```sh
primary=/path/to/checkout-with-pinned-assets
out="$primary/target/integration/threads/thread-sync-dev/fixtures"
python3 -B compat/thread-sync/build.py --toolchains \
    "$primary/target/integration/amd64-20261231/ltp" --out "$out"
python3 -B "$primary/compat/threads/base.py" create aarch64 \
    "$out/arm64" --binary "$out/pthread-arm64"
python3 -B "$primary/compat/threads/base.py" create x86_64 \
    "$out/amd64" --binary "$out/pthread-amd64"
```

## Run and review the pair

Use a prebuilt Keruba kernel with `--network --server-root` for Ubuntu
Base. The run below uses one AArch64 vCPU. Use `--cpus 4` in both runs to
compare at four vCPUs. For x86-64 use `x86_64`, `amd64/root.img`, and the
matching PVH kernel. The runner accepts `--kernel` for the pinned Linux
6.12.121 image if it is installed outside the default path.

```sh
out=target/integration/threads/thread-sync-dev
python3 -B compat/threads/base.py run aarch64 linux "$out/fixtures/arm64/root.img" \
    "$out/linux-arm-1" --cpus 1 --cases 01 02 03 04 05 06 07
python3 -B compat/threads/base.py run aarch64 keruba "$out/fixtures/arm64/root.img" \
    "$out/keruba-arm-1" --cpus 1 --kernel "$KERNEL" --cases 01 02 03 04 05 06 07
python3 -B compat/thread-sync/check.py "$out/linux-arm-1" "$out/keruba-arm-1"
```

Case 07 requires anonymous `MAP_SHARED` and process-shared synchronization.
On profiles without that support, request `--cases 01 02 03 04 05 06` on
both sides. The full Ubuntu Base comparison always checks case 07 when
selected. A single Linux capture can also be reviewed by passing its
directory alone to `check.py`.

```sh
python3 -B -m unittest discover -s compat/thread-sync -p 'test_*.py'
```
