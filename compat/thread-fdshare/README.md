# Waitable children sharing a descriptor table

Each case runs in a fresh glibc process on the [Ubuntu Base fixture](../threads/README.md).
The glibc `clone()` wrapper uses a separate stack with
`CLONE_FILES | SIGCHLD`. The last case also passes `CLONE_VM`.
Parents can wait for these children with ordinary `waitpid()`.

| Case | Expected observation |
| --- | --- |
| 01 `fdshare-table` | The child has a separate address space. Its `dup()`, `close()`, and `FD_CLOEXEC` changes affect the parent's descriptor table. The child sees the parent's flag change on the duplicate and sends a byte before closing the last writer. |
| 02 `fdshare-limits` | The parent lowers its own `RLIMIT_NOFILE` while the child is live. The child's original limit lets it use `dup2()` and `F_DUPFD_CLOEXEC` to install descriptors above the parent's limit. The parent can use and close both descriptors. |
| 03 `fdshare-unshare` | In separate runs, `unshare(CLONE_FILES)` and `close_range(CLOSE_RANGE_UNSHARE)` isolate a child close and its `FD_CLOEXEC` change. `O_NONBLOCK` remains visible through the shared open file description. |
| 04 `fdshare-exec` | The child marks its writer before exec, and the parent sees the flag. The replacement sees the writer closed and closes its remaining reader. The parent keeps both descriptors and exchanges a pipe byte while the replacement is live. |
| 05 `fdshare-exec-failure` | An executable file with invalid contents returns `ENOEXEC`. The child can still use the marked writer, and the parent sees the child clear the flag. The child then sees the parent's close. |
| 06 `fdshare-lifetime` | With `CLONE_VM | CLONE_FILES`, the parent sees the child's memory and descriptor changes before exiting. An observer uses `waitpid()` to confirm the parent's exit and sees `EAGAIN` while the child retains the writer. The child sends a byte and exits, and the observer reads EOF. |

Pipe handshakes order operations and have ten-second timeouts. Each
case has a twenty-second process alarm. The shared-VM child uses raw
syscalls and atomic accesses to avoid using the parent's libc TLS.

## Build and run

Use the [cached native toolchains and disk inputs](../threads/fixtures.md).
From the repository root, build both glibc binaries and Ubuntu Base fixtures.

```sh
out=target/integration/threads/thread-fdshare-run
python3 -B compat/threads/build.py --probe fdshare --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64
do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" \
        --binary "$out/fixtures/pthread-$deb"
done
```

Use the same fixture for the pinned Linux reference and Keruba. Set
`arch` and `deb` to `aarch64` and `arm64`, or to `x86_64` and
`amd64`. Set `KERNEL` to the matching Keruba Server image.

```sh
for cpus in 1 4
do
    python3 -B compat/threads/base.py run "$arch" linux "$out/fixtures/$deb/root.img" \
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B compat/thread-fdshare/check.py \
        "$out/linux-$deb-$cpus/serial.bin" "$out/keruba-$deb-$cpus/serial.bin"
done
```

The fixture runner checks exit statuses and guest shutdown. The checker
validates the exact markers for the selected cases in order. Use
`--cases` to check a subset.

```sh
python3 -B -m unittest discover -s compat/thread-fdshare -p 'test_*.py'
```
