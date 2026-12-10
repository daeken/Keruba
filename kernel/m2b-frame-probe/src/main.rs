//! Keruba M2b frame-pool probe: an isolated, opt-in image.
//!
//! This image is the composed QEMU evidence for `docs/m2b-platform.md` section
//! 4. It installs the fixed EL1 translation regime from section 3 (4 KiB
//! granule, `TTBR0_EL1` rooted in the reserved tables arena, ASID 0, one CPU,
//! DAIF masked, the pool pages unmapped and one invalid scratch leaf), then
//! drives the host-checked `frame-pool` lifecycle core over two real pool pages
//! and the one managed window `0x5000_0000`:
//!
//! 1. Initialize both never-scrubbed pool pages through the private scrub path.
//! 2. Seed B with `0x4242_4242_4242_4242`, read it, and retire that mapping.
//!    Fill and verify A with byte `0x41` and load `0x4141_4141_4141_4141`.
//! 3. Revoke A, refuse stale authority, withdraw A, and install a fresh
//!    read-only mapping of B at the same VA and offset. The fresh load must be
//!    exactly B's value; A's marker, zero or a fault fails the probe.
//! 4. Unmap B with its lease live, close and scrub A (all 4096 bytes, scrub
//!    mapping retired), reallocate the only eligible page, and read zeroes
//!    through the fresh checked mapping.
//!
//! * The image is opt-in (`--features image`), so a default workspace build
//!   compiles nothing from this package and the M1, x86, M2 entry, M2b
//!   activation and M3 EL0 images are untouched.
//! * `image.rs` is the single module that owns `unsafe`: the volatile fixed
//!   address accesses, the page-table construction, the system-register reads
//!   and the calls into the reviewed leaf and MMU assembly.
//! * There is no allocator, no scheduler, no lower EL, no interrupt source, no
//!   DMA, no general page-table service and no Linux ABI. `docs/m2b-frame-pool.md`
//!   is the normative text and lists the non-claims.
//! * A non-AArch64 build of this bin is an inert stub that only links; it is not
//!   the image and no script builds, boots or accepts it.
#![no_std]
#![no_main]
#![deny(unsafe_code)]

#[cfg(target_arch = "aarch64")]
mod image;

#[cfg(not(target_arch = "aarch64"))]
mod other_arch;
