# First self-hosting run, 1 January 2027

An x86-64 Keruba kernel fetched a clean checkout of
[`d421afa`](https://github.com/daeken/Keruba/commit/d421afa4fe6889256dfcdcb90c803fa1d3dc28c4)
from GitHub and built itself. The resulting kernel booted and did it again.
The Linux control, initial kernel and both guest-built kernels were identical
over all **1,235,432 bytes**.

| Booted kernel | What happened in the guest | Cargo release time | Disk check |
| --- | --- | ---: | --- |
| [Linux 6.12.121](linux.serial.txt) | Cloned and built the reference ELF | 25.46 s | [Clean](linux.e2fsck.txt) |
| [Keruba built on Linux](first.serial.txt) | Cloned and built the first guest ELF | 1m 39s | [Clean](first.e2fsck.txt) |
| [First guest ELF](second.serial.txt) | Cloned again and built the second guest ELF | 1m 37s | [Clean](second.e2fsck.txt) |
| [Second guest ELF](boot.serial.txt) | Compiled and ran a fresh Rust program offline | — | [Clean](boot.e2fsck.txt) |

The times come from Cargo. They exclude checkout, disk preparation and
startup. The runs used a single virtual CPU, 3 GiB of RAM and a disposable
2 GiB ext4 image under QEMU 9.2.1 with KVM. They were functional checks
on a shared machine, so the times should only indicate scale.

## How we checked

- The [starting disk](tools.json) had an [empty work directory](work-before.txt),
  no Keruba checkout and no compiled Keruba artifacts. It held Git, the public
  certificate bundle, Bash, Python, Rust 1.100.1 for Linux with the freestanding
  target, GNU linker support, and a public Cargo registry index and archives.
  The host resolved github.com when creating the image. Git verified HTTPS
  inside the VM. No Git credentials were installed.
- Each build started from a new copy of this disk and used the same
  [shell setup](console.sh.txt) and [build script](build.sh.txt). Git did a
  shallow clone of public main, checked its object graph and printed commit
  and tree IDs. Each build used the unedited checkout's
  `bash scripts/linux_build.sh --x86_64 --bootstrap`.
  Cargo ran with `--locked --offline` and one build job. The script failed
  on any tracked or untracked change visible to `git status --porcelain`.
- After shutdown, the host ran read-only `e2fsck -fn`, checked the persisted
  Git ref and origin, and extracted both Cargo's ELF and the guest's copy
  at `/work/kernel` with `debugfs`. We compared the bytes directly before
  booting each extracted copy. All three builds reported SHA-256
  `9f0d9c42fa72554ce9e65db340845301b43382cd3d9bf0e5a9fa62d054b52a5e`.
- The [run record](record.json) retains the launch arguments, commands and
  hashes. Host directories use placeholders. The serial transcripts remove
  carriage returns. A leading `<` on an echoed command is Bash scrolling a
  long line. The record contains the original complete command. Use
  `shasum -a 256 -c SHA256SUMS` here to check the archived text files.

This is a fixed point for one kernel configuration and toolchain. The host
provided QEMU, prepared the starting disk, drove the console and transferred
the ELF between boots. The guests used existing Linux compiler binaries.
We did not rebuild the Rust toolchain or formally verify the compiled image.

Before these runs a smaller Server build of `7efa0f6` also matched Linux
and booted. That attempt resumed after loader changes, so the table starts
with the first uninterrupted builds of the developer kernel.
