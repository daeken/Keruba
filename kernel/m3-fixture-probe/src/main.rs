//! Keruba M3 fixture probe: an isolated, opt-in image.
//!
//! The image places the frozen Linux-era init fixture at its planned EL0
//! addresses, enters it once with the projected PC, SP, SPSR and GPR scrub, and
//! stops fail-closed at the fixture's own first `svc`, which it never services.
//! It is a fixed-regime witness modelled on `kernel/m3-el0-probe`: its frames
//! are probe statics, not admitted pool frames, so it is not a C8 load-and-enter
//! result and makes no proof, isolation, ownership or Linux-ABI claim.
//!
//! * The image is opt-in (`--features image`), so a default workspace build
//!   compiles nothing from this package and the M1, x86, M2 entry and M2b images
//!   are untouched.
//! * `image.rs` is the single module that owns `unsafe`: volatile fixed-address
//!   accesses, the page-table construction, system-register reads and the calls
//!   into the reviewed transition assembly. The generated page source under
//!   `target/` is included there and is never committed.
//! * There is no scheduler, no second process, no allocator, no user-memory
//!   ownership, no interrupt source, no EL0 return to user mode, no syscall
//!   decoding and no Linux ABI. `docs/m3-fixture-probe.md` is the normative text
//!   and the non-claims.
//! * A non-AArch64 build of this bin is an inert stub that only links; it is not
//!   the image and no script builds, boots or accepts it.
#![no_std]
#![no_main]
#![deny(unsafe_code)]

#[cfg(target_arch = "aarch64")]
mod image;

#[cfg(not(target_arch = "aarch64"))]
mod other_arch;
