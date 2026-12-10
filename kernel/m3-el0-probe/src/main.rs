//! Keruba M3 EL0 execution probe: an isolated, opt-in image.
//!
//! This image is the first one that executes user code at EL0. It installs a
//! fixed 4 KiB-granule EL1 translation regime (identity-mapped RAM, one Device
//! region for the console, no writable-executable mapping), enters one pinned
//! EL0 program on a read-only code page with a read-only data page and one
//! RW/NX stack page, and reports exactly one trapping event back at EL1:
//! the planned `svc #0`, the refused write to the read-only page, or (in the
//! `reject` build) a refused near-miss `svc #1` that ends at the panic banner.
//!
//! * The image is opt-in (`--features image`), so a default workspace build
//!   compiles nothing from this package and the M1, x86 and M2 entry images are
//!   untouched.
//! * `image.rs` is the single module that owns `unsafe`: volatile fixed-address
//!   accesses, the page-table construction, system-register reads and the call
//!   into the reviewed transition assembly.
//! * There is no scheduler, no second process, no allocator, no user-memory
//!   ownership, no interrupt source, no EL0 return to user mode and no Linux
//!   ABI. `docs/m3-el0-probe.md` is the normative text and the non-claims.
//! * A non-AArch64 build of this bin is an inert stub that only links; it is
//!   not the image and no script builds, boots or accepts it.
#![no_std]
#![no_main]
#![deny(unsafe_code)]

#[cfg(target_arch = "aarch64")]
mod image;

#[cfg(not(target_arch = "aarch64"))]
mod other_arch;
