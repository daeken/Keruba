# Descriptor release across pthread exit and exec

The probe observes pipe writers and child status across native glibc thread
teardown on the [Ubuntu Base fixture](../threads/README.md). Each case starts
a fresh process. Follow the parent and worker handshakes in `pthread.c` to
identify when the final writer should release.

| Case | Observations |
| --- | --- |
| `01 leader-exit-pipe` | A child leader calls `pthread_exit`. Its worker joins the leader, writes through the inherited descriptor and waits while its parent verifies that the pipe and child stay live. The worker returns with the descriptor still open. The parent reads EOF and reaps status 0 once. |
| `02 worker-cloexec-pipe` | A worker with a live leader replaces the child process. A marked writer stays open until exec, then the parent reads EOF while the replacement waits for a release byte. The replacement uses its retained writer again and the parent reaps status 74 once. |
| `03 worker-exit-group-pipe` | A child worker duplicates the writer, closes the original and writes through the duplicate. The parent confirms the pipe stays open. Another worker calls `exit_group` with the sibling and leader still live. The parent reads EOF and reaps status 75 once. |
| `04 worker-split-pipe` | A worker uses `close_range` with `CLOSE_RANGE_UNSHARE` on one high descriptor and lowers its soft `RLIMIT_NOFILE` to 16. The leader sees the shared soft limit and can still write through the high descriptor. An unrelated higher descriptor remains open. The leader closes its writer aliases, joins the worker and reads EOF while still live. The shared limit persists across join and the leader restores it. |

Case 01 pins the child leader to CPU 0 and the worker to the last CPU in the
child's initial affinity mask. On the one-vCPU fixture both use CPU 0. Each
worker uses a 128 KiB stack. Pipe readiness, joins and child waits are
bounded at ten seconds each. The parent checks the empty, still-open pipe
while the writer is gated.

## Retained comparison

[All eight boots](../results/thread-release-20270101/release.json) at
`da5086c` matched on Ubuntu Base 26.04.1, with AArch64 and x86-64 at one
and four CPUs. Replay the recorded serial streams, statuses, identities,
payloads and shutdown checks offline.

```sh
python3 -B compat/threads/record.py review --suite release
```

## Build and run

Use the [cached native toolchains and disk inputs](../threads/fixtures.md).
Choose a new output directory. Build both guest binaries and their
256 MiB Ubuntu Base disks with the common probe recipe.

```sh
out=target/integration/threads/thread-release-run
python3 -B compat/threads/build.py --probe release --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64; do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" --binary "$out/fixtures/pthread-$deb"
done
```

On an AArch64 QEMU host, run both kernels against the same pristine fixture.
`KERNEL` names a Keruba image built with the Server profile. For x86-64, use
`x86_64`, `amd64/root.img` and the matching kernel and accelerator for the
pair. If the pinned Linux 6.12.121 reference is outside the default location,
pass its path with `--kernel` on the Linux command.

```sh
out=target/integration/threads/thread-release-run
for cpus in 1 4; do
    python3 -B compat/threads/base.py run aarch64 linux "$out/fixtures/arm64/root.img" \
        "$out/linux-arm64-$cpus" --cpus "$cpus" --cases 01 02 03 04
    python3 -B compat/threads/base.py run aarch64 keruba "$out/fixtures/arm64/root.img" \
        "$out/keruba-arm64-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04
    python3 -B compat/thread-release/check.py "$out/linux-arm64-$cpus" "$out/keruba-arm64-$cpus"
done
```

Pass a subset to `--cases` to isolate a case. The offline checker verifies
the exact serial observations, child case exit statuses and clean guest
shutdown. For paired captures it also requires a matching fixture, QEMU
binary and machine configuration. Pass only the Linux capture to validate
that control independently.

```sh
python3 -B -m unittest discover -s compat/thread-release -p 'test_*.py'
```
