# Pthread cancellation and robust ownership

This follow-up workload runs independent native glibc processes on the pinned
Ubuntu Base 26.04.1 root. Deferred cancellation tests use the guest's
`libgcc_s.so.1` during stack unwinding. The last two cases use process-shared
robust mutexes in an anonymous shared mapping. Use a Keruba build with the
Server profile for the full workload.
[Base fixture and launch runner](../threads/README.md#run-the-ubuntu-base-comparison).

The [retained baseline](../results/thread-exit-20261231/exit.json) records all
nine cases on Linux 6.12.121 and Keruba at `308d00b` at one and four vCPUs
on both architectures. Each pair emitted identical case payloads and shut
down cleanly. The four-CPU Keruba runs parked three workers with zero
outstanding contexts. The Linux serial streams redact only the build-banner
identity. Replay checks the stored streams and launch metadata offline.

```sh
python3 -B compat/threads/record.py review --suite exit
```

| Case | Expected result |
| --- | --- |
| `01 cancel-read` | Cancel a live reader on an empty pipe. Its cleanup runs once and join returns `PTHREAD_CANCELED`. |
| `02 cancel-condition` | Cancel a condition waiter. Its cleanup owns the reacquired error-checking mutex, unlocks it and runs once. Join returns `PTHREAD_CANCELED`. |
| `03 robust-recover` | The owner returns from its thread function. The peer gets `EOWNERDEAD`, repairs the protected value, calls `pthread_mutex_consistent`, unlocks and reuses the mutex. |
| `04 robust-unrecovered` | Unlocking an inconsistent mutex without calling `pthread_mutex_consistent` makes both timed lock and trylock return `ENOTRECOVERABLE`. |
| `05 robust-multiple` | A worker calls `pthread_exit` owning three robust mutexes and one ordinary stalled mutex. Each robust mutex reports owner death and recovers. The ordinary mutex remains busy. |
| `06 robust-blocked-waiter` | A peer first sees `EBUSY` and attempts a timed lock while the owner stays live. When the owner exits, the peer gets `EOWNERDEAD`, repairs the value and reuses the lock. |
| `07 robust-list` | Self and explicit TID queries report matching heads for each live thread, distinct heads across the threads, and the native robust-list length. |
| `08 robust-owner-exit` | A child exits with status 61 while owning a process-shared mutex. Its parent reaps it and recovers the mutex. |
| `09 robust-owner-exec` | A child execs this probe while owning a process-shared mutex. The parent recovers while the replacement is alive, releases it over a pipe and reaps status 62. |

The pipe-read and contended-mutex cases use a readiness handshake and a
bounded timed join while the wait condition is still held. The condition case
uses acquisition of the waiter's mutex to establish that the wait released it.
Thread joins, robust locks, pipe handshakes and child waits have deadlines.

## Kernel scope

Both native ABIs register a three-word list head per thread. New threads
and fork children start without a registration. A failed exec preserves
the registration. A successful exec processes each old list before changing
the surviving TID or replacing the address space. Exit also processes the
list before clearing the join word. The walk stops on an unreadable record
or after 2,048 links. It checks the pending operation separately.

The kernel uses its existing CPU 0 exclusion for siblings and shared
aliases. It marks owned words with `FUTEX_OWNER_DIED`, retains the
waiter bit and uses the non-private wake key. Priority inheritance and
multi-user credential checks are outside the current profile. The
[implementation](../../kernel/linux/src/futex/robust.rs) relies on
that serialization. The [wake proof](../../verification/futex-wake/README.md)
covers only the waiter selection step.

## Build and run

The builder uses the same cached native toolchains and SHA-256 package lists
as the first pthread probe. Each fixture is a fresh journaled 256 MiB image
checked with `e2fsck`. The ELF executables and the images are created under
`target/integration/threads/exit-agent/`.

```sh
python3 -B compat/thread-exit/build.py --fixtures
```

On the selected architecture's QEMU host, run both controls against the same
fresh fixture. `KERNEL` names the Keruba image to test. Use `amd64/root.img` and
`x86_64` on the x86-64 KVM host. Pass the pinned Linux reference with `--kernel`
if it is installed outside the default location. Use fresh paths for the two
captures.

```sh
out=target/integration/threads/exit-agent
for cpus in 1 4; do
    python3 -B compat/threads/base.py run aarch64 linux "$out/arm64/root.img" "$out/linux-arm64-$cpus" \
        --cpus "$cpus" --cases 01 02 03 04 05 06 07 08 09
    python3 -B compat/threads/base.py run aarch64 keruba "$out/arm64/root.img" "$out/keruba-arm64-$cpus" \
        --kernel "$KERNEL" --cpus "$cpus" --cases 01 02 03 04 05 06 07 08 09
    python3 -B compat/thread-exit/check.py "$out/linux-arm64-$cpus" "$out/keruba-arm64-$cpus"
done
```

Pass a subset to `--cases` to isolate a failure. The Base runner uses a private
disk copy and retains the raw serial stream, QEMU stderr and launch metadata.
The comparison checks matching fixtures and QEMU configuration, expected case
names and numbered steps, successful exit and shutdown, and identical case
payloads. It runs offline on the saved captures.

```sh
python3 -B -m unittest discover -s compat/thread-exit -p 'test_*.py'
```
