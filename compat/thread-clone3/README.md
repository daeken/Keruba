# Waitable clone3 processes

Each case runs in a fresh glibc process on the Ubuntu Base fixture. The
six direct cases use the raw `clone3` syscall with `SIGCHLD` and a zero
stack for a fork-like child. Cases 05 and 06 exercise glibc's
`posix_spawn` path. They compare the outcome, including when glibc
can fall back to legacy `clone`.

| Case | Observation |
| --- | --- |
| 01 `clone3-fork` | The child has its own PID and TID and sees the parent PID. A pipe keeps the child live for a `WNOHANG` wait. The parent releases it and reaps exit 71. |
| 02 `clone3-pidfd` | Separate `CLONE_PARENT_SETTID` and `CLONE_PIDFD` words return the child PID and a close-on-exec pidfd. `waitid(P_PIDFD, WNOWAIT)` identifies the child and reports exit 72. Ordinary `waitpid` then reaps it. |
| 03 `clone3-files` | A private child close leaves the parent's pipe writer usable. A child with `CLONE_FILES` closes the common writer, and the parent sees `EBADF` and EOF. |
| 04 `clone3-pthread` | A live pthread launches a child. A leader wait with `__WNOTHREAD` reports `ECHILD`, and an ordinary leader wait reaps exit 75. |
| 05 `clone3-spawn` | A file action redirects stdout to a close-on-exec pipe. The exec child writes `S` through the duplicate and exits 76. The parent retains its writer's close-on-exec flag. |
| 06 `clone3-spawn-error` | A close action precedes a failed duplicate from a closed descriptor. `posix_spawn` returns `EBADF`, leaves the caller's PID output unchanged, and reaps the failed child. The parent can still use its pipe writer. |
| 07 `clone3-signals` | With `CLONE_CLEAR_SIGHAND` the child keeps an ignored action and resets a caught handler. The parent keeps both actions. |
| 08 `clone3-tid` | The parent and child TID stores reach their respective copies of private memory. The child exits with its clear-TID address still registered. |

The probe checks PIDs and descriptor numbers by comparing them at
runtime. It emits fixed observation markers after the checks pass. A
twenty-second alarm bounds each case.

## Paired boots

On [the earlier kernel](../results/thread-clone3-20270101/initial.json)
the six direct calls returned `ENOSYS` in each boot. Both glibc cases
already passed. With [the new implementation](../results/thread-clone3-20270101/clone3.json)
all eight results matched Linux on AArch64 and x86-64 with one and four
CPUs. The glibc cases check observable behavior and do not identify the
syscall glibc chose.

Replay the Linux and Keruba captures from the repository root.

```sh
python3 -B compat/threads/record.py review --suite clone3
python3 -B -m unittest compat.threads.test_first_runs
```

## Build and run

Use the cached native glibc toolchains and disk inputs from the
[fixture guide](../threads/fixtures.md). From the repository root, build
both probes and Ubuntu Base fixtures.

```sh
suite=compat/thread-clone3
out=target/integration/threads/thread-clone3-run
python3 -B compat/threads/build.py all --probe clone3 --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64
do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" \
        --binary "$out/fixtures/pthread-$deb"
done
```

Set `arch` and `deb` to `aarch64` and `arm64`, or to `x86_64` and
`amd64`. Set `KERNEL` to the matching Keruba Server image. Use the same
fixture on the pinned Linux reference and Keruba at each vCPU count.

```sh
for cpus in 1 4
do
    python3 -B compat/threads/base.py run "$arch" linux "$out/fixtures/$deb/root.img" \
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04 05 06 07 08
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05 06 07 08
    python3 -B "$suite/check.py" \
        "$out/linux-$deb-$cpus/serial.bin" "$out/keruba-$deb-$cpus/serial.bin"
done
```

The fixture runner validates case exits and guest shutdown. The checker
validates the exact observations in the selected case order. Use
`--cases` to check a subset.

```sh
python3 -B -m unittest discover -s compat/thread-clone3 -p 'test_*.py'
```
