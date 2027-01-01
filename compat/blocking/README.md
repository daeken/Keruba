# Paired blocking I/O checks

This freestanding PID 1 runs the same 34 native syscall cases on Linux
6.12.121 and Keruba. It supports AArch64 and x86-64 with either an initramfs
or a read-only ext4 root. It uses the native syscall numbers and argument
layouts on both architectures, including the raw `ppoll` and `pselect6`
timeout pointers. It requires no guest libc or services.

## Build and run

Use Python 3.11 or newer, Clang and LLD or the local Rust linker. The Server
fixture uses the [ext4 tools](../ext4/README.md). The x86-64 Linux host uses
native e2fsprogs. Other hosts use the repository's cached ext4 tool image.
Build into a new directory and supply a prebuilt Keruba kernel for the same
architecture and profile.

```sh
fixture=target/integration/blocking-arm
python3 -B compat/blocking/check.py build \
  --arch aarch64 --profile initramfs --out "$fixture"
python3 -B compat/blocking/check.py run \
  --arch aarch64 --profile initramfs --payload "$fixture/initramfs.cpio" \
  --keruba target/linux/image/Image --out target/integration/blocking-arm-run
```

For Server, use `--profile server`, the generated `root.img` and Keruba's
network-enabled `--server-root` build. For x86-64, use `--arch x86_64` and
supply Keruba's unstripped PVH ELF. The runner uses the existing launchers
and defaults to the pinned Linux inputs in `~/keruba-oracle/6.12.121/out/Image`
and `~/keruba-oracle/x86_64/guestbin/bzImage`. `--linux` can point to another
copy of the pinned image. `--qemu` selects the emulator. `--accel` selects
KVM or TCG on x86-64. The default is two fresh boots per kernel at one CPU.
Use `--cpus 4` for the multicore comparison or `--boots 1` for a quick local
check. The default deadline is 60 seconds per boot.

## What the cases check

- A signal handler opens a pipe gate before the child supplies data or
  drains a full pipe. Scalar `read`, `readv`, `preadv2` at offset −1,
  `writev`, and `pwritev2` at offset −1 each run with and without `SA_RESTART`.
  The guest checks the child's wait status, the complete byte stream and EOF.
- Short reads check partial data across vector boundaries and the untouched
  buffer tail. Nonblocking short writes leave one page of pipe capacity,
  then check precisely one accepted page and no duplicate data. Zero-byte
  cases exercise scalar, positioned and current-offset vector operations.
- The raw poll and select cases check zero remaining time on expiry, a
  positive remainder below the original timeout on early readiness and
  interruption, and restoration of the temporary signal mask. Readiness
  also checks the returned descriptor bits.
- `getrusage` checks self, thread and child timeval fields. A real handler
  checks its stack location and the `SS_ONSTACK` state. Anonymous shared
  mappings check that the parent observes a child's write across fork.
  The [32-boot comparison](../results/blocking-20270101.json) matches
  on both profiles. The former default-build `EOPNOTSUPP` now fails
  this check.

The output directory retains each full serial capture, QEMU stderr, command,
exit status and parsed results. The manifest records input and log hashes.
Every boot must end at the kernel's clean powerdown marker after a complete
probe transcript. Kernel diagnostics, QEMU stderr, nonzero QEMU status and
expired deadlines fail the observation. The runner returns zero for a pass,
one for a Keruba mismatch against an accepted Linux reference, and two for a
broken reference or a failed observation.

Run the host parser tests with:

```sh
python3 -B -m unittest discover -s compat/blocking -p 'test_*.py'
```
