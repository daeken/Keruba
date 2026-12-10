//! Machine stop through QEMU's `isa-debug-exit` test device.
//!
//! The probe needs a *clean, observable* stop so the smoke test can tell
//! "finished and exited" from "wedged". AArch64 has PSCI `SYSTEM_OFF` for that;
//! bare x86-64 has no architectural power-off, and ACPI-based shutdown would
//! mean parsing firmware tables - boot infrastructure this slice deliberately
//! does not build.
//!
//! Instead the machine contract names one QEMU test device explicitly:
//! `-device isa-debug-exit,iobase=0x501,iosize=0x4`. Any **byte** write to that
//! port makes the emulator exit with status `(byte << 1) | 1`. That is a
//! documented QEMU facility for tests, not a platform service: it exists only
//! because the smoke test passes the device on its own command line.
//!
//! Two consequences are stated in `docs/x86-boot-contract.md` and repeated here
//! because they are trust assumptions:
//!
//! * a *word* or *dword* write to `0x501` also exits, with a status derived from
//!   the low byte, so the width used below is part of the contract;
//! * if the device is missing the write is ignored (an unclaimed I/O port),
//!   and the CPU parks in `cli; hlt` instead. The probe then has marker-only
//!   evidence, and the smoke test fails because it requires the exit status.

use core::arch::asm;

/// I/O port the pinned launch profile gives `isa-debug-exit`.
pub const ISA_DEBUG_EXIT_PORT: u16 = 0x501;

/// Exit code for a successful boot: QEMU exit status `(0x10 << 1) | 1` = 33.
pub const EXIT_NORMAL: u8 = 0x10;
/// Exit code for the panic path: QEMU exit status `(0x11 << 1) | 1` = 35.
pub const EXIT_PANIC: u8 = 0x11;

/// Make QEMU exit with `(code << 1) | 1`; park if the device is not there.
///
/// Diverges: there is no continuation after a machine exit request in this
/// profile, and a returning write would mean the device is absent.
pub fn qemu_exit(code: u8) -> ! {
    // SAFETY: `out` to an unclaimed I/O port is ignored by the CPU; the device
    // at this port exists only when the pinned launch profile provides it. The
    // block is not `nomem`, so this store is not moved before the console writes
    // that precede it.
    unsafe {
        asm!("out dx, al", in("dx") ISA_DEBUG_EXIT_PORT, in("al") code,
             options(nostack, preserves_flags));
    }
    // Reached only if the exit device is absent (or the write did not take
    // effect); never continue past a failed stop.
    crate::cpu::park()
}
