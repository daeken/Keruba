//! Keruba early x86-64 serial boot probe: the composition crate's x86-64 bin.
//!
//! This is the x86-64 sibling of `kernel/src/main.rs`, not a second kernel. It
//! exists to answer one question on the pinned QEMU profile - does the
//! documented handoff reach Rust and produce the exact hello line? - and it
//! claims nothing else: no userspace, scheduler, interrupts, paging policy,
//! allocator, SMP, Linux ABI or verification.
//!
//! * `arch_x86_64` owns every `unsafe` block, the boot assembly, the hardware
//!   contracts behind it, and the `Uart` capability this crate is handed at
//!   entry. `docs/x86-boot-contract.md` is the normative text.
//! * This crate is `#![deny(unsafe_code)]` and stays that way. The only
//!   relaxation is the `#[unsafe(no_mangle)]` on the entry point - whichever
//!   arm of the dispatch provides it - and only because the export name is a
//!   linker contract: neither carries an `unsafe` block or an unsafe operation.
//!
//! # Why this file is a dispatch
//!
//! Cargo cannot select a `[[bin]]` by target, and `--all-features` builds every
//! bin of this package whatever the target, so a non-x86-64 build of this bin
//! has to link. The probe lives in `probe.rs` behind
//! `cfg(target_arch = "x86_64")`; every other target gets `other_arch.rs`, an
//! inert image whose only job is to link and to say, if anyone boots it, that
//! it is not the probe. No script builds, boots or accepts that artifact, and
//! `scripts/x86_smoke.py` always names `--target x86_64-unknown-none`.
#![no_std]
#![no_main]
#![deny(unsafe_code)]

#[cfg(target_arch = "x86_64")]
mod probe;

#[cfg(not(target_arch = "x86_64"))]
mod other_arch;
