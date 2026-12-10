//! Boot entry for the x86-64 serial probe: assembly handoff and the trusted
//! bootstrap step.
//!
//! `boot.s` is the only code that runs before Rust. QEMU's `-kernel` loader
//! reaches it through the PVH direct-boot path (see the file header there) in
//! 32-bit protected mode; it zeroes `.bss`, installs the identity map, enables
//! long mode and calls [`keruba_arch_entry`] with the entry `CR0` and the PVH
//! `start_info` address.
//!
//! [`keruba_arch_entry`] is the trusted bootstrap step of the composition: it
//! claims the COM1 capability and hands it, with the recorded loader facts, to
//! the composition crate's entry point. It is the only code that can mint a
//! [`Uart`].
use core::arch::global_asm;

use crate::console::Uart;

// `boot.s` is AT&T syntax; the x86 default for inline assembly is Intel.
global_asm!(include_str!("boot.s"), options(att_syntax));

/// `CR0.PE`: protected mode enabled. The loader must already have set it.
pub const CR0_PE: u32 = 1 << 0;
/// `CR0.PG`: paging enabled. The loader must have left it clear.
pub const CR0_PG: u32 = 1 << 31;

/// The loader handoff as observed at entry, passed opaquely to composition.
///
/// Only two facts are recorded, both read by `_start` before it writes any
/// control register:
///
/// * `entry_cr0` - the CPU mode the loader actually delivered (protected mode,
///   paging off). This is the x86-64 analogue of the AArch64 `CurrentEL`/`SPSel`
///   readback: the contract is checked, not asserted.
/// * `start_info` - the PVH `start_info` physical address from `%ebx`. It is
///   recorded and **not read**: this probe claims nothing about the memory map,
///   the command line or RAM, and an address that happens to be readable is not
///   evidence of RAM (C1).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootFacts {
    /// `CR0` as read at entry, before the mode transition.
    pub entry_cr0: u32,
    /// `%ebx` at entry: the PVH `start_info` physical address. Never
    /// dereferenced.
    pub start_info: u32,
}

unsafe extern "C" {
    /// Defined by the composition crate (`kernel`), which cannot be named from
    /// here because the dependency runs the other way. The ABI is written down
    /// in `docs/x86-boot-contract.md`: `extern "C" fn(BootFacts, Uart) -> !`.
    fn keruba_kernel_main(facts: BootFacts, uart: Uart) -> !;
}

/// Claim the console and transfer control to the composition crate.
///
/// # Safety
///
/// Reached exactly once, from `_start`, on the single CPU, in 64-bit mode with
/// `CR0.PG`/`CR0.PE`/`CR4.PAE`/`EFER.LME` set by `boot.s`, a valid 64 KiB stack,
/// zeroed `.bss`, interrupts masked and the first 2 MiB identity mapped. Every
/// unsafe precondition in this crate assumes that; see
/// `docs/x86-boot-contract.md`. Calling it at any other time or place would
/// violate them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn keruba_arch_entry(start_info: u32, entry_cr0: u32) -> ! {
    let uart = Uart::claim();
    let facts = BootFacts {
        entry_cr0,
        start_info,
    };
    // SAFETY: the caller (boot assembly) guarantees every precondition listed
    // on this function, which is exactly what `keruba_kernel_main` expects.
    unsafe { keruba_kernel_main(facts, uart) }
}
