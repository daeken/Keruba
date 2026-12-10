//! Keruba M2b activation-only image: static-inspection checkpoint.
//!
//! This is an isolated, opt-in image. It exists so the exact three-segment ELF,
//! the linked descriptor and fixed table description, the vector table and the
//! switch/observation assembly can be reviewed and checked statically. **No
//! script in this slice launches it**, not even paused: `docs/m2b-platform.md`
//! section 1's qualified same-child resumer is a separate, unimplemented
//! component, and nothing here is an admission check, a receipt, a proof or a
//! claim of execution.
//!
//! * The image shares no code with the M1 bootstrap, the M2 entry probe, the
//!   authority model or the planner. It is `#![no_std]`, has no dependencies
//!   and no public API.
//! * `aarch64.rs` is the single module that owns `unsafe` (volatile fixed-
//!   address reads, the slice over the linked table description and the park
//!   loop). Every operation there is a read/write of one documented fixed
//!   address or the linked, checked description.
//! * There is no allocator, capability/authority object, mapping API, MMIO
//!   service, receipt, EL0 transition, timer use or writable page table after
//!   the switch. The pool and all spare table pages stay unmapped; scratch is
//!   an invalid leaf.
//! * A non-AArch64 build of this bin is an inert stub that only links; it is
//!   not the image and no script builds, boots or accepts it.
#![no_std]
#![no_main]
#![deny(unsafe_code)]

#[cfg(target_arch = "aarch64")]
mod aarch64;

#[cfg(not(target_arch = "aarch64"))]
mod other_arch;
