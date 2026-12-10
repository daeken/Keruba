//! CPU-level primitives: exception level, stack selection, core identity,
//! barriers and parking.
//!
//! These are the only places that read system registers in M1. They are pure
//! reads or unconditional state changes with no hardware ownership attached, so
//! they are plain functions rather than capabilities: unlike the UART, nothing
//! can be corrupted by calling them twice, and there is nothing to hand out.

use core::arch::asm;

/// Exception level the image insists on running at (`docs/boot-contract.md`).
pub const REQUIRED_EL: u64 = 1;

/// `SPSel` value M1 requires: `1` = `SP_EL1`, i.e. the core runs in EL1h.
pub const REQUIRED_SPSEL: u64 = 1;

/// Affinity-0 of the current core, from `MPIDR_EL1`.
///
/// `Aff0` is the low 8 bits of `MPIDR_EL1`. On the pinned QEMU machine the boot
/// core reports 0; M1 requires `-smp 1` and parks anything else at entry.
pub fn mpidr() -> u64 {
    let mpidr: u64;
    // SAFETY: reading MPIDR_EL1 at EL1 is always allowed; it has no side
    // effects and no memory operand, and the register is read-only from EL1.
    unsafe {
        asm!("mrs {}, mpidr_el1", out(reg) mpidr, options(nomem, nostack, preserves_flags));
    }
    mpidr
}

/// `Aff0` of the current core, from `MPIDR_EL1`.
///
/// `Aff0` is the low 8 bits of `MPIDR_EL1`. On the pinned QEMU machine the boot
/// core reports 0; M1 requires `-smp 1` and parks anything else at entry.
pub fn mpidr_aff0() -> u64 {
    mpidr() & 0xff
}

/// Current exception level (0..=3), from `CurrentEL`.
pub fn current_el() -> u64 {
    let current: u64;
    // SAFETY: reading CurrentEL is allowed at EL1 and has no side effects; only
    // bits 2..4 are defined, which is why they are shifted out.
    unsafe {
        asm!("mrs {}, currentel", out(reg) current, options(nomem, nostack, preserves_flags));
    }
    (current >> 2) & 0b11
}

/// Which stack pointer is selected: `1` = `SP_EL1` (EL1h), `0` = `SP_EL0`.
///
/// `_start` executes `msr spsel, #1` before installing the boot stack, so M1
/// never runs on an undefined `SP_EL0`. This reader exists so the composition
/// crate can check that, instead of relying on the reset value.
pub fn sp_sel() -> u64 {
    let spsel: u64;
    // SAFETY: reading SPSel at EL1 is allowed and has no side effects.
    unsafe {
        asm!("mrs {}, spsel", out(reg) spsel, options(nomem, nostack, preserves_flags));
    }
    spsel & 1
}

/// Full system barrier: make all prior accesses (including MMIO writes) visible
/// before the next instruction, then synchronise the instruction stream.
///
/// Ordering only — it drains no device. See `console::Uart::sync`.
pub fn full_barrier() {
    // SAFETY: `dsb sy`/`isb` are barrier instructions with no memory operand of
    // their own and cannot fault at EL1.
    unsafe {
        asm!("dsb sy", options(nostack));
        asm!("isb", options(nostack));
    }
}

/// Sleep the current core forever. Used for non-boot cores and as the fallback
/// when PSCI shutdown is unavailable.
pub fn park() -> ! {
    loop {
        // SAFETY: `wfe` at EL1 has no memory operand and cannot fault; the loop
        // makes it a deliberate, documented halt rather than a stray wait.
        unsafe {
            asm!("wfe", options(nomem, nostack, preserves_flags));
        }
    }
}
