//! Boot entry for the M1 image.
//!
//! The entry point is assembly (`boot.s`), because the compiler cannot be
//! trusted to leave the stack pointer, `.bss` and the interrupt mask in the
//! state the AArch64 reset values leave undefined. It runs, in order:
//!
//! 1. `msr daifset, #0xf` — mask IRQ/FIQ/SError for the whole of M1.
//! 2. read `MPIDR_EL1.Aff0`; a non-zero affinity parks that core forever.
//! 3. `msr spsel, #1` — select `SP_EL1` explicitly (EL1h) instead of relying on
//!    the reset value of `SPSel`.
//! 4. load `sp` from `__stack_top` (the 64 KiB stack reserved by `linker.ld`).
//! 5. zero `[__bss_start, __bss_end)` in 8-byte stores, then `dsb sy`/`isb`.
//! 6. `bl keruba_arch_entry`.
//!
//! `keruba_arch_entry` is the trusted bootstrap step of the composition: it
//! claims the console capability and hands it to the composition crate's entry
//! point. It is the only code that can mint a `Uart`.
use core::arch::global_asm;

use crate::console::Uart;

global_asm!(include_str!("boot.s"));

unsafe extern "C" {
    /// Defined by the composition crate (`kernel`), which cannot be named from
    /// here because the dependency runs the other way. The ABI is written down
    /// in `docs/boot-contract.md`: `extern "C" fn(Uart) -> !`.
    fn keruba_kernel_main(uart: Uart) -> !;
}

/// Claim the console and transfer control to the composition crate.
///
/// # Safety
///
/// Reached exactly once, from `_start`, on affinity 0, at EL1h (`SPSel = 1`),
/// with IRQs/SError masked, a valid 64 KiB stack and a zeroed `.bss`. Every
/// unsafe precondition in this crate assumes that; see `docs/boot-contract.md`.
/// Calling it at any other time or place would violate them.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn keruba_arch_entry() -> ! {
    let uart = Uart::claim();
    // SAFETY: the caller (boot assembly) guarantees every precondition listed
    // on this function, which is exactly what `keruba_kernel_main` expects.
    unsafe { keruba_kernel_main(uart) }
}
