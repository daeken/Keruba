# Thread compatibility

The [first native record](../results/threads-20261231/native.json) covers
13 cases on Ubuntu Base 26.04.1. Linux 6.12.121 and Keruba at
`cdfbd2d` passed all 13 on each architecture at one and four CPUs.
All four-CPU Keruba runs parked three workers with no outstanding
contexts. Siblings share memory and can run on different CPUs over time.
Execution within each address space remains serialized.

Replay the eight stored boots without booting a VM.

```sh
python3 -B compat/threads/record.py review
```

The record pins the input hashes, machine arguments, numbered payloads
and shutdown checks. The eight console transcripts and eight empty QEMU
stderr streams are in [native](../results/threads-20261231/native/).
Only the Linux build account in the version banner was redacted. The
manifest records both original and retained hashes. The x86 Linux image
hash was matched to the pinned reference using the launch record. Supply
`--x86-linux /path/to/bzImage` to `record.py capture` to check the
image bytes as well. This archive describes one revision. Use the
commands below for a new build.

## Native pthread probe

Build the amd64 and arm64 executables using the cached Debian Bookworm
GCC 12 and glibc 2.36 inputs already pinned in [compat/ltp](../ltp/README.md).

```sh
python3 -B compat/threads/build.py
```

The builder uses the pinned native Docker image for each architecture
and verifies the corresponding `amd64.sha256` or `arm64.sha256` package
list before extracting a temporary compiler sysroot. The containers run
offline in RAM, and the build does not execute the probes. Use
`--toolchains DIR` if the existing `amd64-debs` and `arm64-debs`
directories are elsewhere. Pass `amd64` or `arm64` to build just one
architecture.

The default outputs are `target/integration/threads/pthread-amd64` and
`target/integration/threads/pthread-arm64`. They are dynamic PIE executables
that use the Ubuntu guest's loader and glibc. The build prints each
binary's SHA-256 and native ELF interpreter.

## Run the Ubuntu Base comparison

Build the [Ubuntu Base inputs](../ubuntu/README.md) and the pinned BusyBox
for the guest architecture, then create one 256 MiB disk. The example uses
Arm. Run the x86-64 variant on a host with KVM and use `x86_64` in place
of `aarch64`, `--x86_64` on the kernel build, and the matching Linux
bzImage. The built disk can be copied to the QEMU host.

```sh
out=target/integration/threads/arm-run
python3 -B compat/threads/base.py create aarch64 "$out/input"
kernel=$(bash scripts/linux_build.sh --network --server-root)
for n in 1 4; do
    python3 -B compat/threads/base.py run aarch64 linux "$out/input/root.img" "$out/linux-$n" --cpus "$n"
    python3 -B compat/threads/base.py run aarch64 keruba "$out/input/root.img" "$out/keruba-$n" --cpus "$n" --kernel "$kernel"
done
```

Each boot takes a private copy of the disk, runs each case in its own
process, and keeps the launch arguments, input hashes, status, raw console
and QEMU stderr in a new directory. Use `--cases 01 04` to isolate cases
and `--timeout` to bound a boot. The fixture waits one second for serial
output to drain before powering off.

## Inside the guest

For the [Ubuntu cloud console](../ubuntu/cloud.md), put the matching
executable in an executable guest directory such as `/run`. A serial
runner can send base64 in separate short commands, decode it to the
guest file, and check the binary SHA-256 before invocation. This keeps
the pristine cloud disk pinned. Run each case in a fresh process and
apply a runner timeout to each case. Cases 02 and 10 use a writable
temporary directory and `/proc/self/exe`, respectively.

```sh
/run/keruba-pthread --list
TMPDIR=/run /run/keruba-pthread 01
```

| Case | Check |
| --- | --- |
| 01 `identity-tls` | Shared PID, distinct native TID, live `pthread_self` identity, initial and isolated compiler TLS |
| 02 `shared-fd` | Descriptor close and duplication, shared offset, visible descriptor flags |
| 03 `mutex` | Contended trylock, ownership handoff, protected memory |
| 04 `condition-wake` | Wait and signal in both directions under the associated mutex |
| 05 `condition-timeout` | Monotonic timeout and reacquired error-checking mutex |
| 06 `thread-signal` | SIGUSR1 to the child with the leader blocking that signal |
| 07 `thread-exit` | Explicit `pthread_exit`, cleanup, thread-key destructor and join result |
| 08 `join-wake` | Busy tryjoin, timed-out join on a held child, completion after release |
| 09 `repeat` | 128 creates and joins in groups of four live workers with distinct TIDs and fresh compiler TLS |
| 10 `worker-exec` | Exec from a nonleader, original process PID, a new leader TID equal to that PID and fresh TLS |
| 11 `worker-exit-group` | A live leader and worker exit as a group and the waiting parent receives status 61 |
| 12 `leader-exit` | A worker joins the thread that called `pthread_exit`, keeps the process identity, then exits last |
| 13 `worker-fork` | A child forked by a live worker has its own leader TID and the parent process PID, and the parent leader reaps status 62 |

Each child uses a 128 KiB stack. Each selected case emits `KERUBA-PTHREAD
NN BEGIN name`, numbered `STEP` markers, and `KERUBA-PTHREAD NN PASS
name` on exit status zero. Failures include the case number, source
line, error number and failed operation.
