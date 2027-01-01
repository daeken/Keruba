# Waitable CLONE_VM processes

Each case runs in a fresh glibc process on the Ubuntu Base fixture. The
glibc `clone()` wrapper supplies a separate stack and uses
`CLONE_VM | SIGCHLD` for a child with its own thread group. The parent
stays runnable and collects the child with ordinary `waitpid()`.
Keruba schedules one user of the shared VM at a time.

All six cases [matched Linux 6.12.121](../results/thread-vm-20270101/vm.json)
at `5858c7a` on both AArch64 TCG and x86-64 KVM with one and four CPUs.
Run `python3 -B compat/threads/record.py review --suite vm` to replay the
eight captures offline.

| Case | Observation |
| --- | --- |
| 01 `vm-identity` | The child reports the parent PID via `getppid()` and its own PID and TID both match the PID returned by `clone()`. The parent and child have distinct PIDs, and the child's local address falls within the supplied child stack. Both observe the other's writes, the parent sees the live child with `WNOHANG`, and it reaps exit status 71. |
| 02 `vm-files` | The child sets `FD_CLOEXEC`, reads `a` and closes its descriptor. The parent retains the descriptor and its original flag, and it reads `b` at the shared offset of 1. |
| 03 `vm-clear-tid` | With `CLONE_PARENT_SETTID`, the parent sees the live child's TID. The child requeues the parent's waiter onto the `CLONE_CHILD_CLEARTID` word. Its exit clears the word and wakes the waiter. |
| 04 `vm-private-futex` | The parent's `FUTEX_WAIT_PRIVATE` succeeds after the child's `FUTEX_WAKE_PRIVATE` reports one waiter. The processes share a private futex key through their common VM. |
| 05 `vm-exec` | A child writes to a private page in the shared VM before it execs `/proc/self/exe`. The new image maps a zeroed page at the same address with `MAP_FIXED_NOREPLACE`. A pipe handshake keeps both images live while the parent and replacement child write and check their independent pages. |
| 06 `vm-altstack` | The parent installs an alternate signal stack before cloning without `CLONE_VFORK`. The child's query reports `SS_DISABLE` and the parent keeps its original registration. |

Case 03 uses the shared futex operation for the kernel's clear-TID wake.
Requeueing a real waiter prevents a cleared word alone from passing the
wake check. Case 04 waits on an unchanged private futex word, so success
requires a wake on the matching key. Pipe and futex waits use ten-second
bounds. The case watchdog bounds `waitpid()` and other operations. The
clone callbacks use raw Linux syscalls and atomic memory accesses to keep
libc TLS state out of the shared-VM child path.

The [first run](../results/thread-vm-first-20270101/README.md) also
includes the earlier Keruba kernel at `4da7c1d`, which returned
`EINVAL` for every case. The original Linux control timed out in
case 03 on four x86-64 CPUs. This run remains incomplete. The revised
case reads the live TID, enters the futex wait and only prints the
first observation after verifying the child's exit and cleared TID.
This removes console I/O from that interval. No retry or alternate
wait result is accepted.

## Build and run

Use the cached native glibc toolchains and disk inputs in the
[fixture guide](../threads/fixtures.md). From the repository root,
build the probe and a fresh Ubuntu Base image for each architecture.

```sh
suite=compat/thread-vm
out=target/integration/threads/thread-vm-run
python3 -B compat/threads/build.py all --probe vm --out "$out/fixtures"
for pair in aarch64:arm64 x86_64:amd64
do
    deb=${pair#*:}
    python3 -B compat/threads/base.py create "${pair%:*}" "$out/fixtures/$deb" \
        --binary "$out/fixtures/pthread-$deb"
done
```

Use the same fixture and QEMU invocation for the paired kernels on each
architecture. Set `arch` and `deb` to `aarch64` and `arm64`, or to
`x86_64` and `amd64`, and set `KERNEL` to the matching Keruba Server image.
Run on one and four vCPUs.

```sh
for cpus in 1 4
do
    python3 -B compat/threads/base.py run "$arch" linux "$out/fixtures/$deb/root.img" \
        "$out/linux-$deb-$cpus" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B compat/threads/base.py run "$arch" keruba "$out/fixtures/$deb/root.img" \
        "$out/keruba-$deb-$cpus" --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05 06
    python3 -B "$suite/check.py" "$out/linux-$deb-$cpus" "$out/keruba-$deb-$cpus"
done
```

The checker validates the pinned Linux image, case order, exact
observations, successful exits and clean shutdown. Paired captures must
have matching fixture and QEMU digests and equivalent machine options.
Pass a single Linux capture to check the reference on its own.

```sh
python3 -B -m unittest discover -s "$suite" -p 'test_*.py'
```
