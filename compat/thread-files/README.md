# File descriptor tables across pthread unshare

The first five cases call glibc's `unshare` from a pthread while the original thread
stays live on the [Ubuntu Base fixture](../threads/README.md). Each case runs
in a fresh process.

| Case | Observation |
| --- | --- |
| 01 `files-zero` | After `unshare(0)`, the leader observes the worker's close-on-exec flag and closed writer in the shared table. Its reader sees EOF. |
| 02 `files-offset` | After `unshare(CLONE_FILES)`, the worker sets `FD_CLOEXEC` and `O_APPEND`. The leader sees only `O_APPEND`. They read `a`, `b` and `c` from the same open file description at offsets 0, 1 and 2. The worker sees the leader clear `O_APPEND`, and the leader sees the final offset of 3. |
| 03 `files-pthread` | A new pthread inherits the split worker's alias with `FD_CLOEXEC`. Its close and flag update reach the worker's table. The leader still sees no alias and `FD_CLOEXEC=0` on its original descriptor. |
| 04 `files-fork` | A child forked by the worker sees the worker's flags and alias, transfers one byte and exits with status 74. Closing descriptors in the child leaves both worker descriptors open. |
| 05 `files-eof` | After the leader closes its writer, its empty nonblocking pipe returns `EAGAIN`. It receives `K` from the worker and gets `EAGAIN` again while the worker holds the writer. Returning from the worker releases the final writer and the leader reads EOF. |
| 06 `files-clone` | The glibc `clone` wrapper starts a thread without `CLONE_FILES`. It retains its process ID, changes a descriptor flag, closes its reader and writes through the copied writer. The leader keeps the original reader and its flags and sees EOF after the worker exits. |

Pipe handshakes and joins order the reads and descriptor changes. The waits
have ten-second bounds to diagnose stalls. Expected results depend on
descriptor state and messages exchanged between threads.

## Saved run

The [eight serial captures](../results/thread-files-20270101/files.json)
compare Linux 6.12.121 and Keruba `0fc3407` on Arm and x86-64 at
one and four CPUs. All six cases produced identical markers in
every boot. The [hosted tests](../../kernel/linux/src/process/tests/files.rs)
also exercise private tables through `clone3` and allocation failure
before publishing a thread ID.

```sh
python3 -B compat/threads/record.py review --suite files
```

## Build and run

Use the [cached native toolchains and disk inputs](../threads/fixtures.md).
Build the glibc binaries and Ubuntu Base fixtures in a new directory.

```sh
out=target/integration/threads/thread-files-run
python3 -B compat/threads/build.py --probe files --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64
do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" \
        --binary "$out/fixtures/pthread-$deb"
done
```

Run Linux and Keruba with the same fixture on each architecture at one and
four vCPUs. Set `arch` and `deb` to `aarch64` and `arm64`, or to `x86_64`
and `amd64`. Set `KERNEL` to the matching Keruba Server image. Pass
`--kernel` to the Linux command if the pinned Linux reference is outside
its default location.

```sh
out=target/integration/threads/thread-files-run
for cpus in 1 4
do
    python3 -B compat/threads/base.py run "$arch" linux "$out/fixtures/$deb/root.img" \
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B compat/thread-files/check.py "$out/linux-$deb-$cpus" "$out/keruba-$deb-$cpus"
done
```

The checker verifies exact observations in the requested case order,
case exit statuses and clean guest shutdown. Paired captures also need
identical fixture and QEMU digests and machine options. Pass a single
Linux capture to check the reference on its own.

```sh
python3 -B -m unittest discover -s compat/thread-files -p 'test_*.py'
```
