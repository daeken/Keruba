# Process record locks and file descriptor tables

Each case runs in a fresh glibc process on the [Ubuntu Base fixture](../threads/README.md).
It uses an anonymous regular file from `memfd_create()` and applies `F_SETLK`
and `F_GETLK` to its first byte. Forked observers inherit the open file
description in a separate descriptor table. They check the conflict and its
reported PID, or acquire the byte when it is free.

| Case | Observation |
| --- | --- |
| 01 `locks-shared` | A child created with `clone(CLONE_FILES \| SIGCHLD)` sees the parent's lock as its own and can unlock it. It then takes a lock the parent can unlock. An observer reports the PID of each process when it takes the lock. |
| 02 `locks-exit` | A shared-table child exits, and an observer still reports the owner's lock. The observer acquires the byte after the owner exits with its descriptor open. |
| 03 `locks-close` | A shared-table child closes an alias while holding its original descriptor open. The parent sees the alias closed, and an observer acquires the byte while the child is still alive. |
| 04 `locks-unshare` | The shared-table child calls `unshare(CLONE_FILES)` and then sees a conflict with the parent's lock. Its unlock and descriptor close leave the parent descriptor and lock in place. |
| 05 `locks-pthread` | A pthread calls `close_range()` with `CLOSE_RANGE_UNSHARE` on one alias. The leader's lock survives, and the worker sees a conflict with the shared process PID. After the worker takes its own lock, an observer reports the process PID. Closing the leader's alias leaves the worker lock held, and closing the worker's descriptor releases it. |
| 06 `locks-ranges` | A child takes a disjoint write lock and exits. When the parent bridges the gap, the joined range reports the PID of the leftmost holder. Replacing the middle with a read lock leaves that PID on both ends. |

Pipe handshakes keep actors live at the required steps. Pipe waits have
ten-second bounds and a twenty-second watchdog bounds each case. The
conflict check accepts either `EAGAIN` or `EACCES` from `F_SETLK`.

## Build and run

Use the [cached native toolchains and disk inputs](../threads/fixtures.md).
Build the glibc probe and Ubuntu Base fixtures in a new directory.

```sh
suite=compat/thread-locks
out=target/integration/threads/thread-locks-run
python3 -B compat/threads/build.py all --probe locks --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64
do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" \
        --binary "$out/fixtures/pthread-$deb"
done
```

Use the same fixture and QEMU configuration for each paired run. Set
`arch` and `deb` to either `aarch64` and `arm64`, or `x86_64` and `amd64`.
Set `KERNEL` to the matching Keruba Server image.

```sh
for cpus in 1 4
do
    python3 -B compat/threads/base.py run "$arch" linux "$out/fixtures/$deb/root.img" \
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B "$suite/check.py" "$out/linux-$deb-$cpus/serial.bin" "$out/keruba-$deb-$cpus/serial.bin"
done
```

The fixture runner checks exit statuses and guest shutdown. The checker
validates the exact markers for the selected cases in order. Use
`--cases` to check a subset.

```sh
python3 -B -m unittest discover -s "$suite" -p 'test_*.py'
```
