# Fork-like clone3 at the descriptor limit

The Ubuntu Base runner starts a fresh glibc process per case. Each probe
sets a soft `RLIMIT_NOFILE` of 12 and fills the remaining slots with
close-on-exec duplicates of stdout. It then requests a fork-like
`clone3` with private memory and descriptor tables, `SIGCHLD`,
`CLONE_PIDFD` and `CLONE_PARENT_SETTID`.

| Case | Observation |
| --- | --- |
| 01 `fork-capacity-outputs` | A full table yields `EMFILE`, leaves both output words at their sentinels and leaves no waitable child. The retry uses the one freed slot. |
| 02 `fork-capacity-pipe` | The original pipe writer and its duplicate both transfer bytes after the failure. An empty nonblocking read yields `EAGAIN` while the duplicate is open and EOF after it closes. The alias slot is refilled and the retry uses the original writer slot. |
| 03 `fork-capacity-lock` | An independent process queries and tries to acquire the first-byte POSIX write lock on an inherited memfd. It reports the parent's lock before the attempt, after `EMFILE` and after recovery and reap. |
| 04 `fork-capacity-pthread` | A worker pthread alternates eight failed calls with successful one-slot retries while the leader joins it. Each child is reaped and the freed pidfd slot can be filled again. |

Every successful call returns the child PID in the TID word and a
close-on-exec pidfd in a free slot. The child checks that slot is
closed in its own table. The parent identifies the exit through the
pidfd and reaps the child through `waitpid`. A 20-second alarm bounds
each case. The probe expects a writable stdout, an initial soft limit
of at least 12 and room for the case's setup descriptors plus a filler.

The earlier [general close path](../results/thread-capacity-20270101/before/capacity.json)
and the [checked cancellation path](../results/thread-capacity-20270101/capacity.json)
matched the same Linux captures. This is a regression check for the
[reference count proof](../../verification/file-copy/README.md#cancelling-an-unpublished-copy).
Replay both with `python3 -B -m unittest compat.threads.test_first_runs`.

## Build and run

Use the pinned native glibc toolchains and Ubuntu Base disks from the
[fixture guide](../threads/fixtures.md). From the repository root, build
both probes and fixtures.

```sh
suite=compat/thread-capacity
out=target/integration/threads/thread-capacity-run
python3 -B compat/threads/build.py all --probe capacity --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64
do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" \
        --binary "$out/fixtures/pthread-$deb"
done
```

Set `arch` and `deb` to `aarch64` and `arm64`, or to `x86_64` and
`amd64`. Set `KERNEL` to the corresponding Keruba Server image. Use the
same fixture for the pinned Linux reference and Keruba at each CPU count.

```sh
for cpus in 1 4
do
    python3 -B compat/threads/base.py run "$arch" linux "$out/fixtures/$deb/root.img" \
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04
    python3 -B "$suite/check.py" \
        "$out/linux-$deb-$cpus/serial.bin" "$out/keruba-$deb-$cpus/serial.bin"
done
```

The runner checks guest case exits and shutdown. The checker verifies the
exact markers in each saved stream and accepts a subset in the requested
order with `--cases`.

```sh
python3 -B -m unittest discover -s compat/thread-capacity -p 'test_*.py'
```
