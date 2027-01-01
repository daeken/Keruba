# First AArch64 rebuilds, 1 January 2027

Keruba cloned the public [`867a47b` revision](https://github.com/daeken/Keruba/commit/867a47b3c26980306c6b478e94d2d7314b748a89)
from GitHub over HTTPS and compiled a new Arm kernel. That kernel booted
on another fresh disk, fetched the same commit and built the same Image.
All **1,011,712 bytes** of each guest output matched the Linux control.

| Kernel booted | Guest work | Release build | Disk check |
| --- | --- | ---: | --- |
| [Linux 6.12.121](linux.serial.txt) | Fresh clone and control build | 41.76 s | [Clean](linux.e2fsck.txt) |
| [Keruba cross-built on macOS](first.serial.txt) | Fresh clone and first native rebuild | 3m 34s | [Clean](first.e2fsck.txt) |
| [First native rebuild](second.serial.txt) | Fresh clone and second native rebuild | 4m 25s | [Clean](second.e2fsck.txt) |
| [Second native rebuild](boot.serial.txt) | Offline Rust compile and execution, Git checks | — | [Clean](boot.e2fsck.txt) |

The final guest printed `Hello from Rust on aarch64!` and all eight
commands returned zero. This run exercised the compiler. The separate
Verus runs use a disk that also contains the verifier and solver.

## What was compared

- QEMU 11.1.4 ran one Arm CPU with Hypervisor.framework and 3 GiB RAM
  on Apple silicon. The three builds started with separate copies of
  a [tool disk](tools.json) with an [empty work directory](work-before.txt).
  The fourth boot used a copy of the second checkout with QEMU outbound
  networking restricted.
- The [console](console.sh.txt) and [guest build script](build.sh.txt)
  ran Git 2.53.0, native Linux Rust and Cargo 1.100.1, and LLVM tools.
  Main moved between rebuilds. Git fetched the original revision by ID.
  The commit, tree, object graph and clean checkout checks passed again.
- After each shutdown the host inspected the ext4 filesystem read-only.
  For each build it checked the detached Git HEAD and origin, extracted
  both the release Image and `/work/kernel`, and compared all their bytes.
  All six files have SHA-256
  `293d0fc52fec77db5d479191d05344aa393066575144fe6a51ff9c332947a166`.
- The macOS cross-build used to start the first Keruba guest has a
  different hash, `cf62ade075fdc625b2c48a7c9e3f214587d2e8742df1a87302e4ea186dd6bea5`.
  The [replay runner](../../../bootstrap/README.md) boots the Linux guest's
  output directly to keep the compiler host platform fixed.

[Record](record.json) includes the actual chain of kernel and disk
hashes, commands, original serial digests and QEMU arguments with host
filenames replaced. Published text uses LF and omits trailing whitespace.
Times are individual observations under varying host load. Run
`shasum -a 256 -c SHA256SUMS` here to check the saved files.
