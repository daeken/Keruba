//! AArch64 (ARMv8.0-A, EL1) platform layer for the Keruba M1 boot milestone.
//!
//! # Why this crate exists
//!
//! Every `unsafe` block in Keruba M1 lives in this crate. The composition crate
//! (`kernel`) is `#![deny(unsafe_code)]`, so any new unsafe code has to appear
//! here, next to the hardware contract it depends on, and be reviewed as such.
//!
//! # Shape of the interface
//!
//! The platform hands out capabilities instead of providing ambient access:
//! [`console::Uart`] can only be obtained through the boot trampoline in
//! [`boot`], and is passed to the composition crate as an argument. The single
//! documented exception is the panic path in [`emergency`], which cannot receive
//! arguments and is isolated there.
//!
//! # Boot contract (normative summary)
//!
//! * CPU: AArch64, entered at **EL1h** (`SPSel = 1`, `SP_EL1`) with the MMU and
//!   caches off and all interrupts masked.
//! * Cores: **one** (`-smp 1`). `_start` parks every non-boot core it can see.
//! * Devices: exactly one, the PL011 UART at `0x0900_0000`. Interrupts are
//!   never enabled; the UART is polled. No other MMIO is touched.
//! * Memory: the image is linked at `0x4008_0000` and owns `.text`, `.rodata`,
//!   `.data`, `.bss` and a 64 KiB boot stack. There is no allocator, no paging
//!   and no other memory is used.
//! * Exit: PSCI `SYSTEM_OFF` over the HVC conduit, else an infinite `wfe`.
//!
//! The M1 full document, including every unsafe precondition, is
//! `docs/boot-contract.md` in the repository root. The separately gated
//! `entry-probe` feature adds the M2 entry/vector/timer/GIC modules; its
//! normative profile is `docs/m2-entry-contract.md` and it is not part of a
//! default M1 image.
#![no_std]

pub mod boot;
pub mod console;
pub mod cpu;
pub mod emergency;
#[cfg(feature = "entry-probe")]
pub mod entry;
#[cfg(feature = "entry-probe")]
mod gic;
pub mod psci;
#[cfg(feature = "entry-probe")]
mod timer;

// The external-initrd image supplies its own entry and lower-EL vectors. Its
// private boot path may claim these devices once instead of using M1's entry.
#[cfg(feature = "entry-probe")]
pub mod runtime;
