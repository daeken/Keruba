# ELF load geometry

The [linked checks](../../kernel/linux/src/elf_load.rs) choose the ELF image
window, validate one `PT_LOAD` program header and decide whether the segment
fits alongside the existing plan entries. The kernel's
[ELF parser](../../kernel/linux/src/elf.rs) consumes the resulting checked
segment. The [proof](proof.rs) and kernel compile the same Rust bodies.

| Image | Load bias | User window |
| --- | ---: | --- |
| AArch64 or x86-64 `ET_EXEC` | `0` | `[0x00010000, 0x08000000)` |
| AArch64 or x86-64 main `ET_DYN`, including direct musl execution | `0x00400000` | `[0x00400000, 0x08000000)` |
| Xavier `ET_EXEC` | `0` | `[0x00010000, 0x0a000000)` |
| Xavier main `ET_DYN` | `0x00400000` | `[0x00400000, 0x0a000000)` |
| All profiles, `ET_DYN` interpreter | `0x0c000000` | `[0x0c000000, 0x10000000)` |

The first two rows describe the default builds. Even during QEMU rehearsal,
the Xavier build maps the interrupt controller and console through privileged
aliases above the user range. Its main image and [heap](../heap/README.md)
stop before the VirtIO MMIO table at 160 MiB. The interpreter stays fixed.
Compile-time checks tie these bounds together in the VM and platform code.

Verus checks exact acceptance and error classification against the mathematical
model. An accepted header has checked rebasing, a nonempty memory range and
both ends rounded to 4096-byte boundaries inside its window. File and virtual
offsets match modulo 4096. An ELF alignment larger than one has a single set
bit and matching residues at that alignment. The part of the first file page
preceding the segment starts at a nonnegative, page-aligned offset. The
complete initialization slice stays within the file and fits in the mapped
span. The only admitted permissions are R, RX and RW. Plan admission rejects
page overlap and permits at most sixteen segments.

The proof starts with decoded integers and the existing segment slice. The
full ELF byte parser, entry and auxiliary-vector setup, interpreter resolution,
relocation, VFS and mapping installation are outside this suite. The native
tests run through the actual parser under both architecture configurations.
They include static ELF acceptance and rejection, the native PIE and
interpreter paths, direct dynamic execution, file prefixes and segment limits.
The same parser also plans files using only metadata reads. Tests cover a
sparse executable, a long interpreter path and a failed read. The
[ext4 loader](../../kernel/linux/src/exec/stream.rs) uses that interface.
Disk reads, batching, and cleanup of an incomplete address space have
separate regression tests and remain outside this proof.

Run with the [pinned Verus and Rust versions](../../docs/verification.md) and
Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/elf-load/verify.py
```

The runner uses `--no-cheating` and requires twelve private changes to the
linked source to fail verification for each window. The parser tests run
on the default AArch64, x86-64 and Xavier profiles.
