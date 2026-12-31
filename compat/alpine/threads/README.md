# Alpine native pthreads

These probes exercise the same native musl loader Alpine 3.25.1 uses on
AArch64 and x86-64. Each case runs in its own process on a read-only ext4
root, reports its exit status, and has a 15-second guest watchdog. The
runner checks exact case markers, preserves individual failures, and
requires a clean guest shutdown.

| Case | Check |
| --- | --- |
| 01 `create-join-tls` | Two simultaneous workers get initialized and zero-filled TLS and distinct `errno` storage. Each keeps its TLS value and returns its own join token while the leader keeps its TLS. |
| 02 `condition-handoff` | A condition wait releases the mutex for the leader. The leader publishes a value, signals, and unlocks. The worker observes the value and acknowledges it under the mutex. |
| 03 `condition-broadcast` | Three workers wait at each of three generations. Every broadcast lets each worker observe that generation before the leader advances. |
| 04 `condition-timeout` | An empty monotonic condition wait returns `ETIMEDOUT` at or after its deadline. Unlocking the error-checking mutex verifies the waiter reacquired it. |
| 05 `worker-fork` | A worker forks while the leader is live. The child reports through a pipe after checking its parent PID. The worker waits for the expected status and joins with the leader's TLS intact. |
| 06 `repeat-join` | 128 create/join iterations each observe fresh TLS. Workers alternate returning normally and calling `pthread_exit` with the expected join token. |

Workers use semaphore gates and mutex-protected predicates. The only
deliberate delay is the 25 ms deadline in case 04.

## What changed

At `09fd064`, case 03 reached its first step and timed out with status
142 on all four Keruba TCG guests. The other five cases passed. The same
fixtures passed all six cases on Linux. Both native musl loaders use
`FUTEX_REQUEUE` when one waiter hands off to the next during a condition
broadcast. Once the kernel could move a waiter with a zero wake count,
all six cases passed on Keruba at one and four CPUs on AArch64 TCG,
x86-64 TCG and x86-64 KVM. The x86-64 Linux KVM controls also passed.

## Replay the recorded boots

The [offline archive](../../results/alpine-threads-20261231/manifest.json)
contains 16 boots. The six Linux 6.12.121 controls and six fixed Keruba
`b23135c` boots passed all six cases. The four pre-fix Keruba `09fd064`
boots ended case 03 with status 142 after its first step and passed the
other five cases. Replay validates the exact case output, QEMU launch
and exit, input digests, boot CPU count, and clean shutdown. It checks
the retained serial bytes against the recorded hashes. The Linux
build banner's user and host field was redacted, and the original
serial digest is preserved alongside the retained digest.

```sh
python3 -B compat/alpine/threads/record.py review
```

Replay requires Python and the checked-in archive. To retain the
original captures again from the local integration directory, supply a
new output path to `record.py capture`.

## Build from the offline cache

The builder checks the minirootfs against the existing architecture pin.
It compiles against the shared LP64 pthread declarations in the
repository-pinned musl development APK used by the BusyBox toolchain,
then links the PIE to the exact native musl loader from the selected
Alpine root. It checks the ELF machine type, interpreter and TLS
segment. The read-only root creation reuses the offline Alpine
formatter.

From the repository root, use Clang and either LLD or Rust's `rust-lld`.
The default development APK path is
`~/keruba-oracle/m4-busybox/inputs/apk/musl-dev-1.2.5-r14.apk`. Use
`--headers` or `--archive` for a cached input in another location.

```sh
out=target/integration/threads/musl-thread-dev
python3 -B compat/alpine/threads/build.py aarch64 "$out/arm64"
python3 -B compat/alpine/threads/build.py x86_64 "$out/amd64"
```

Each directory contains `musl-thread`, `musl.so` and `root.img`. For
example, if the x86-64 Alpine cache is under the checkout's integration
directory, add
`--archive target/integration/amd64-alpine/cache/alpine-minirootfs-3.25.1-x86_64.tar.gz`
to the x86-64 command.

## Run and review

Use the pinned Linux 6.12.121 references and a prebuilt Keruba Server
kernel for the matching architecture. Use separate new directories for
each boot. Supply `--cpus 4` for a four-vCPU run or `--cases` to
select independent cases by ID. Both profiles provide the VirtIO NIC and
RNG needed by the Server image, with restricted guest networking. x86-64
uses TCG by default and accepts
`--accel kvm` on a KVM host.

```sh
out=target/integration/threads/musl-thread-dev
python3 -B compat/alpine/threads/run.py run aarch64 linux "$out/arm64/root.img" \
    "$out/arm-linux-1" --kernel ~/keruba-oracle/6.12.121/out/Image
python3 -B compat/alpine/threads/run.py run aarch64 keruba "$out/arm64/root.img" \
    "$out/arm-keruba-1" --kernel "$KERUBA_ARM"
python3 -B compat/alpine/threads/run.py run x86_64 linux "$out/amd64/root.img" \
    "$out/x86-linux-1" --kernel "$LINUX_X86"
python3 -B compat/alpine/threads/run.py run x86_64 keruba "$out/amd64/root.img" \
    "$out/x86-keruba-1" --kernel "$KERUBA_X86"
python3 -B compat/alpine/threads/run.py review "$out/arm-linux-1"
python3 -B -m unittest discover -s compat/alpine/threads -p 'test_*.py'
```

The runner retains the launch command and input digests, raw serial and
QEMU stderr, and QEMU exit status in each capture directory.
