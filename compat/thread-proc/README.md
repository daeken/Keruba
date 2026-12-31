# Native pthread procfs

This probe reads the process's own procfs entries from native glibc threads
on the [Ubuntu Base fixture](../threads/README.md). Each case runs in a fresh
process. The checker requires exact case names and observations, guest exit
statuses of zero, and a clean powerdown. Successful markers omit numeric PIDs.

| Case | Check |
| --- | --- |
| 01 `proc-identity` | Both threads resolve `/proc/self` to the leader and `/proc/thread-self` to the calling task. The `Tgid`, `Pid`, `PPid` and `Threads` fields agree with `getpid`, `gettid` and `getppid` through `self`, `thread-self` and `/proc/self/task/<tid>/status`. |
| 02 `proc-task-list` | `/proc/self/task` lists just the leader before launch, exactly the leader and three parked workers during the case, and just the leader after joins. `/proc` directory enumeration lists the leader. The workers are absent from that listing, and their direct `/proc/<tid>/status` paths still resolve. |
| 03 `proc-comm` | A worker sets its name with `PR_SET_NAME`. The leader reads that name with `pthread_getname_np` and from the worker's `comm` file. A sibling rename with `pthread_setname_np` reaches the worker's own `PR_GET_NAME` and `comm` while the leader retains its own name. |
| 04 `proc-detach` | The leader detaches eight workers in sequence. Each appears in the process's task list while parked and runs its TLS destructor exactly once on exit. Each exit removes the worker's task status and returns the process to one listed thread. |
| 05 `proc-descriptor` | A worker reads the `self` and `thread-self` links for an open `/dev/null` descriptor. Reopening the thread's descriptor link reaches the same character device and leaves the original descriptor usable. |

Workers use 256 KiB stacks. Semaphores keep threads live while the case checks
their proc entries and carry the TLS destructor completion. After join or
detached cleanup, the leader polls for one remaining task with a monotonic
deadline, allowing the kernel to finish removing exited tasks. Semaphore
waits and joins have deadlines. A 20-second alarm bounds each case.

## Replay the recorded boots

Linux 6.12.121 and Keruba at `db45c7e` passed all five cases on
AArch64 TCG and x86-64 KVM at one and four CPUs. The
[record](../results/thread-proc-20261231/procfs.json) pins the kernel,
fixture, probe and exact ordered observations for each boot.
Run `python3 -B compat/threads/record.py review --suite procfs` from
the repository root. The Linux banner omits the build user's identity.

## Build the probes and fixtures

Use the [pinned Debian Bookworm GCC and glibc inputs](../threads/build.py) and
cached Ubuntu Base assets.

```sh
out=target/integration/threads/thread-proc-dev
python3 -B compat/thread-proc/build.py --fixtures --out "$out/fixtures"
```

The builder writes `pthread-arm64`, `pthread-amd64`, `arm64/root.img` and
`amd64/root.img` under `fixtures/`. To use caches from another checkout in a
detached worktree, build the binaries with that toolchain cache and stage the
fixtures from the checkout that holds the Base archives.

```sh
primary=/path/to/checkout-with-pinned-assets
out="$primary/target/integration/threads/thread-proc-dev"
python3 -B compat/thread-proc/build.py \
    --toolchains "$primary/target/integration/amd64-20261231/ltp" --out "$out/fixtures"
python3 -B "$primary/compat/threads/base.py" create aarch64 \
    "$out/fixtures/arm64" --binary "$out/fixtures/pthread-arm64"
python3 -B "$primary/compat/threads/base.py" create x86_64 \
    "$out/fixtures/amd64" --binary "$out/fixtures/pthread-amd64"
```

## Run Linux controls and compare with Keruba

Pass `--kernel` if the pinned Linux 6.12.121 reference is installed outside the
runner's default path. For x86-64 use `x86_64`, `amd64/root.img`, and the pinned
Linux x86-64 `bzImage`.

```sh
out=target/integration/threads/thread-proc-dev
for cpus in 1 4; do
    python3 -B compat/threads/base.py run aarch64 linux "$out/fixtures/arm64/root.img" \
        "$out/linux-arm-$cpus" --cpus "$cpus" --cases 01 02 03 04 05
    python3 -B compat/thread-proc/check.py "$out/linux-arm-$cpus"
done
```

To compare with Keruba, use a kernel built with `--network --server-root` with
the same architecture, CPU count, accelerator and fixture as the Linux run.

```sh
python3 -B compat/threads/base.py run aarch64 keruba "$out/fixtures/arm64/root.img" \
    "$out/keruba-arm-1" --cpus 1 --kernel "$KERNEL" --cases 01 02 03 04 05
python3 -B compat/thread-proc/check.py "$out/linux-arm-1" "$out/keruba-arm-1"
```

Run the host parser tests without a guest.

```sh
python3 -B -m unittest discover -s compat/thread-proc -p 'test_*.py'
```
