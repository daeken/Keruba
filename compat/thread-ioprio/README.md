# Native pthread I/O priority

This probe exercises Linux I/O priority syscalls from native glibc threads
on the [Ubuntu Base fixture](../threads/README.md). Each case starts in a
fresh process and emits two ordered observations with stable names.

| Case | Check |
| --- | --- |
| 01 `ioprio-self` | Read the raw default through both the calling-task selector and an explicit TID. Round-trip idle and best-effort priorities, then reset to the default. Invalid selectors and classes return `EINVAL`. A missing TID returns `ESRCH`. |
| 02 `ioprio-threads` | A pthread inherits its creator's explicit priority. The leader and worker keep independent raw values while both are live, and the worker sees the value assigned to its TID. |
| 03 `ioprio-group` | A forked group leader creates a private process group containing itself, its worker and its child. Both group selectors assign values to all three tasks. With the leader at nice 19 and raw priority unset, the group reports best-effort level 7. A better explicit worker priority takes precedence. |
| 04 `ioprio-fork-exec` | A child forked by a nonleader inherits that worker's priority. The child assigns itself an idle priority and verifies it after reexecuting the probe. The worker and leader retain their own distinct priorities. |

Workers use 256 KiB stacks. Semaphore waits and joins have six-second
deadlines. A pipe keeps the group member live for the group checks, and
each process has a 20-second watchdog covering child waits and exec.

Rebuild the Arm input with the [thread fixture prerequisites](../threads/fixtures.md).

```sh
out=target/ioprio-guest
python3 -B compat/threads/build.py arm64 --probe ioprio --out "$out"
python3 -B compat/threads/base.py create aarch64 "$out/arm64" --binary "$out/pthread-arm64"
```

For x86-64 use `amd64` for the compiler and paths, and `x86_64` for
the guest. Select `--cases 01 02 03 04` with `compat/threads/base.py run`
on Linux and Keruba. To review all eight [retained boots](../results/thread-ioprio-20261231/ioprio.json),
run `python3 -B compat/threads/record.py review --suite ioprio`.

These checks cover priority state as observed through the syscall ABI.
Keruba submits disk operations synchronously. The priority cannot yet
change the order in which the device receives requests.
