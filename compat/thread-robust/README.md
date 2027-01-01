# Native robust futex lists on exit and exec

The probe runs on the [Ubuntu Base fixture](../threads/README.md). Each case
uses writable shared anonymous mappings and fork children with private glibc
state. The children register their own native 64-bit `robust_list_head` using
`set_robust_list` and confirm the pointer and 24-byte length with
`get_robust_list`. The parent compares exact 32-bit futex words. The
[glibc thread-exit probe](../thread-exit/README.md) covers mutex recovery
through the pthread API.

The [original captures](../results/thread-robust-20270101/robust.json)
compare Keruba `e025172` with Linux 6.12.121 on AArch64 TCG and x86-64
KVM at one and four CPUs. Run
`python3 -B compat/threads/record.py review --suite robust` from the
repository root to verify the eight saved boots without running QEMU.

## Observations

| Case | Expected observation |
| --- | --- |
| 01 `robust-positive` | The child reads back its registration and exits with status 81. The word eight bytes after the list link becomes `FUTEX_OWNER_DIED`. |
| 02 `robust-negative` | The child exits with status 82. The word eight bytes before the list link becomes `FUTEX_OWNER_DIED`. |
| 03 `robust-owner-filter` | The child exits with status 83. Its word becomes `FUTEX_OWNER_DIED \| FUTEX_WAITERS` and the word tagged with the live parent's TID and `FUTEX_WAITERS` keeps both. |
| 04 `robust-pending` | Two children exit with status 84. One leaves its pending entry off an empty list. The other leaves its pending entry at the start of a two-node list. The parent observes `FUTEX_OWNER_DIED` in both pending words and the linked successor. |
| 05 `robust-limit` | The child exits with status 85. The first 2,048 words of a valid 2,049-node list become `FUTEX_OWNER_DIED`. Node 2,049 keeps the child's TID, while the separate pending word becomes `FUTEX_OWNER_DIED`. |
| 06 `robust-exec` | The child execs `/proc/self/exe`. While the replacement image is live, the parent observes `FUTEX_OWNER_DIED \| FUTEX_WAITERS` in the old shared word. The parent releases the replacement and reaps status 86. |

Cases 01 through 05 check the words after `waitpid` reaps the owner. In case 06,
the replacement sends a ready byte on an inherited pipe and waits for a
release byte on a second pipe. The parent checks the word and verifies the
child is still live before it releases the replacement. `FUTEX_WAITERS` is
checked as a bit in the word.

## Build and run

Use the [cached native toolchains and disk inputs](../threads/fixtures.md).
Build the glibc binaries and Ubuntu Base fixtures in a new directory.

```sh
out=target/integration/threads/thread-robust-run
python3 -B compat/threads/build.py --probe robust --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64
do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" \
        --binary "$out/fixtures/pthread-$deb"
done
```

Run the pinned Linux reference and Keruba with the same fixture on each
architecture at one and four vCPUs. Set `arch` and `deb` to `aarch64` and
`arm64`, or to `x86_64` and `amd64`. Set `KERNEL` to the matching Keruba
Server image. Pass `--kernel` to the Linux command if the reference is
outside its default location.

```sh
out=target/integration/threads/thread-robust-run
for cpus in 1 4
do
    python3 -B compat/threads/base.py run "$arch" linux "$out/fixtures/$deb/root.img" \
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B compat/thread-robust/check.py "$out/linux-$deb-$cpus" "$out/keruba-$deb-$cpus"
done
```

The checker validates case order, exact observation markers, exit statuses
and clean shutdown. Paired captures must use identical fixture and QEMU
digests and machine options. Pass a single Linux capture to check the
reference on its own.

```sh
python3 -B -m unittest discover -s compat/thread-robust -p 'test_*.py'
```
