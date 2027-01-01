# First waitable CLONE_VM captures

The original six-case glibc probe ran on Ubuntu Base 26.04.1 with Linux
6.12.121 and two Keruba Server revisions. AArch64 used QEMU TCG and x86-64
used QEMU KVM. Each architecture ran with one and four vCPUs. The manifest
pins the exact guest source, native probe binaries, ext4 images, kernels
and QEMU executable or launcher, with the portable launch commands.

| Architecture | vCPUs | Linux 6.12.121 | Keruba before (`4da7c1d`) | Keruba after (`5858c7a`) | Matching cases |
| --- | ---: | --- | --- | --- | --- |
| AArch64 | 1 | 6 passed | 6 rejected at `clone()` | 6 passed | 01–06 |
| AArch64 | 4 | 6 passed | 6 rejected at `clone()` | 6 passed | 01–06 |
| x86-64 | 1 | 6 passed | 6 rejected at `clone()` | 6 passed | 01–06 |
| x86-64 | 4 | 5 passed, 03 failed | 6 rejected at `clone()` | 6 passed | 01, 02, 04–06 |

Every pre-implementation case returned `EINVAL` from the shared
`clone(CLONE_VM | SIGCHLD | flags, …)` call and exited with status 1.
The x86-64 four-vCPU Linux control for case 03 (`vm-clear-tid`)
observed the child's TID publication before the parent's `FUTEX_WAIT`
returned `ETIMEDOUT` and the guest case exited with status 1. This
capture leaves the cause unresolved and blocks that individual
comparison. Its Keruba counterpart passed case 03 as an independent
observation. Each of the twelve VMs powered down with QEMU status 0 and
empty QEMU stderr.

The archive preserves the exact original guest source and complete
serial and stderr streams, including all case markers and guest exit
rows. The Linux build banners have their `user@host` fields replaced by
`build identity redacted`. Serial line endings and the Keruba bytes
are preserved. Launch arguments replace the host QEMU, kernel and disk
paths with `$QEMU`, `$KERNEL` and `$ROOT`. The manifest records
original and retained SHA-256 hashes for each serial stream.

Replay all twelve captures offline from the repository root with
`python3 -B -m unittest compat.threads.test_vm_first`. The replay checks
the retained bytes, case framing and observations, and the 23 matching
case pairs.
