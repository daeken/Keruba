//! Capture-only lower-AArch64 synchronous entry fragment.
//!
//! The crate carries no Rust beyond the `global_asm!` invocation. Its entire
//! content is `src/capture.S`,
//! assembled into the crate object by the pinned toolchain's LLVM assembler so
//! that the gate builds the exact bytes it inspects. Keeping it a crate rather
//! than a bare `.S` file is deliberate: the assembler is then the same pinned
//! compiler every other image uses, and nothing on the host can silently
//! cross-assemble this fragment with a different LLVM.
//!
//! `global_asm!` is safe to invoke and adds no `unsafe` block of its own; the
//! crate contains no `unsafe` code at all. It contributes no Rust item and no
//! memory access, and `capture_check.py` audits the assembled instructions
//! rather than trusting the source.
//!
//! `docs/m3-el0-sync-capture.md` is the normative text. This object is not
//! bootable, is not wired into any vector table, and captures nothing at
//! runtime: it is code generation and ABI evidence only.
#![no_std]

core::arch::global_asm!(include_str!("capture.S"));
