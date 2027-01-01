# glibc fork in multithreaded processes

The Ubuntu Base runner starts a fresh glibc process for each case.
Each case calls libc `fork()` while another pthread is live.

| Case | Observation |
| --- | --- |
| 01 `atfork-order` | Two registrations produce prepare callbacks in reverse order. The parent and child each run their respective callbacks in registration order. |
| 02 `atfork-mutex` | Prepare observes a mutex held by a peer, asks the peer to commit its value and release the mutex, then acquires it. The child callback sees the protected snapshot. The parent callback unlocks the mutex and the parent acquires it again. |
| 03 `atfork-snapshot` | Prepare changes a private byte and the parent callback changes its own copy. The child sees the prepare value and changes its copy. Both processes see each other's writes to a temporary file through the inherited descriptor. |
| 04 `atfork-worker-exec` | A worker forks while the leader stays live. Its callbacks see the worker's thread-local value. The child executes the same program, checks that thread-local storage is initialized again, and reports through an inherited pipe. |
| 05 `atfork-signals` | The child inherits the calling thread's mask as adjusted by prepare. Its pending set starts empty for the tested signals. The parent callback restores the original mask and the parent retains both pending signals. |

Pipes and the mutex establish the ordering of observations. A
20-second alarm bounds each parent. Child callbacks use copied state
and, in the fork/exec case, write an observation to a pipe. Child code
uses async-signal-safe operations until `execve` or `_Exit`.

The [first comparison](../results/thread-atfork-20270101/atfork.json)
matched Linux 6.12.121 at `e106a85` for all five cases on AArch64
and x86-64 with one and four CPUs. Replay the saved consoles with
`python3 -B compat/threads/record.py review --suite atfork`.

## Build and run

Use the pinned native glibc toolchains and Ubuntu Base disks from the
[fixture guide](../threads/fixtures.md). From the repository root, build
both probes and fixtures.

```sh
suite=compat/thread-atfork
out=target/integration/threads/thread-atfork-run
python3 -B compat/threads/build.py all --probe atfork --out "$out/fixtures"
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
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04 05
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05
    python3 -B "$suite/check.py" \
        "$out/linux-$deb-$cpus/serial.bin" "$out/keruba-$deb-$cpus/serial.bin"
done
```

The runner checks guest case exits and shutdown. The checker verifies the
exact markers in each saved stream and accepts a subset in the requested
order with `--cases`.

```sh
python3 -B -m unittest discover -s compat/thread-atfork -p 'test_*.py'
```
