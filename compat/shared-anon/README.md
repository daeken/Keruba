# A parent and child sharing memory on the small kernel

[This program](probe.c) is PID 1. The initramfs contains a dynamically
linked executable, Alpine's native musl interpreter and the console.
It needs no disk, network or full distribution. The main thread checks
its initial CPU affinity before doing any work.

* A child waits on the first word of an anonymous shared page. The
  parent uses `FUTEX_CMP_REQUEUE` to move exactly one sleeping waiter
  to another word. A wake on the old word, a private wake and a wake
  on a neighboring word must all return zero. The matching shared
  wake returns one. The child observes the parent's value and exits.
* A parent locks a process-shared mutex before forking. The child must
  observe `EBUSY` and acknowledge it on a pipe. A process-shared
  condition variable then coordinates 16 exchanges of a counter.
  Each turn checks the exact value under the mutex. After collecting
  the child the parent destroys both objects and unmaps the page.
* PID 1 creates and joins 16 threads. Each starts with fresh thread-local
  storage and writes through a new zero-filled shared mapping. Its joiner
  checks both the returned pointer and the original thread's TLS.

The [first CPU-counted comparison](../results/shared-anon-20270101/manifest.json)
used the small initramfs kernel at `d6b2b82`. Each architecture ran two
Linux and two Keruba boots at one and four CPUs. All 16 passed. Keruba
serializes threads in a single address space and processes that share
writable pages. The tests establish progress under this scheduling
rule. They do not establish simultaneous execution in a shared space.

## Replay the archive

```sh
python3 -B compat/shared-anon/record.py review
python3 -B -m unittest discover -s compat/shared-anon
```

The review checks both builds, all four kernel digests, the launch
arguments, the console protocol, CPU count and clean shutdown. At four
CPUs Keruba must also report worker activity and park all three workers.
The Arm Linux console has the user and host removed from its build
banner. The x86-64 Linux guest uses the usual quiet command line.
The archive includes the original and retained serial hashes. Replaying
it needs only Python. Rebuilding a disk or starting QEMU is unnecessary.

## Run a fresh pair

Use the [cached musl inputs](../alpine/threads/README.md#build-from-the-offline-cache)
and a standard initramfs kernel for each architecture. Both use the
[pinned Linux controls](../blocking/README.md). Build on the Mac, then
transfer the x86-64 archive and matching kernel to the KVM host.

```sh
arch=aarch64
out="target/integration/shared-anon-$arch"
python3 -B compat/shared-anon/check.py build --arch "$arch" --out "$out/build"
for n in 1 4; do
  python3 -B compat/shared-anon/check.py run --arch "$arch" --cpus "$n" \
    --payload "$out/build/initramfs.cpio" --keruba "$KERNEL" --out "$out/cpu-$n"
done
```

On x86-64 use `arch=x86_64` and pass `--accel kvm` to `run`.
If needed, supply the pinned minirootfs to `build` with `--archive`
and the reference kernel to `run` with `--linux`. Each output directory
must be new. The builder records hashes in `build.json`. Each run
stores the commands, input hashes, exit status and complete serial
and stderr streams alongside `manifest.json`.
