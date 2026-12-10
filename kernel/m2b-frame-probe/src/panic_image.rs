//! The terminal-slot panic image: one `svc` from EL1t, one terminal vector.
//!
//! `src/panic_main.rs` is the bin root and the narrative; this module is the
//! AArch64 image body and the only place in this bin that owns `unsafe`.
//!
//! The image links the clean image's `vectors.s` unchanged - the same sixteen
//! slot bodies, the same `__m2bf_spx_sync_handler`, the same record - plus the
//! seven-instruction probe in `sp0_probe.s`. It installs no regime: the MMU stays
//! off, so every address below is a physical address, exactly as the M1 boot
//! contract hands the image over.

#![allow(unsafe_code)]

use core::arch::{asm, global_asm};
use core::fmt::Write as _;
use core::panic::PanicInfo;
use core::ptr::addr_of;

use arch_aarch64::console::Uart;
use arch_aarch64::{cpu, emergency};

global_asm!(include_str!("vectors.s"));
global_asm!(include_str!("sp0_probe.s"));

// --- Symbols defined by the assembly and the linker script ------------------

unsafe extern "C" {
    static __m2bf_vectors: u8;
    static __m2bf_record: u8;
    static __stack_top: u8;
    /// Enter EL1t and execute the pinned `svc #0`; diverges through the
    /// `+0x000` current-EL SP_EL0 synchronous slot.
    fn __m2bf_sp0_sync_probe(sp_el0: u64) -> !;
}

// --- Pinned values ----------------------------------------------------------

const PANIC_BANNER: &str = "¡AY KERUBA!";

/// Retained in .rodata so the runner can prove which build it booted. It is
/// never printed.
const MODE_MARKER: &str = "M2b frame-pool terminal-slot panic probe";

const DAIF_ALL: u64 = 0x3c0;
const SCTLR_M: u64 = 1 << 0;

/// The vector page, from `linker-panic.ld`.
const VECTORS_ADDR: u64 = 0x0000_0000_4008_1000;
/// The pinned exception record, from `linker-panic.ld`.
const RECORD_ADDR: u64 = 0x0000_0000_4009_3000;
const RECORD_BYTES: u64 = 0x120;
const STACK_LO: u64 = 0x0000_0000_4009_4000;

// --- Composition entry point -----------------------------------------------

/// Composition entry point, called once from the reviewed M1 boot trampoline.
///
/// `#[unsafe(no_mangle)]` fixes the symbol the boot assembly reaches; the ABI is
/// contractually `extern "C" fn(Uart) -> !`, entered at EL1h with DAIF masked,
/// one core running, `.bss` zeroed, `SP_EL1` selected and a valid stack.
#[unsafe(no_mangle)]
pub extern "C" fn keruba_kernel_main(mut uart: Uart) -> ! {
    core::hint::black_box(MODE_MARKER.as_bytes());

    check_entry_state();
    let _ = writeln!(
        uart,
        "M2B FRAME PANIC: boot ok, el={} spsel={} daif_masked={} aff0={} mmu_off={}",
        cpu::current_el(),
        cpu::sp_sel(),
        yes(read_daif() & DAIF_ALL == DAIF_ALL),
        cpu::mpidr_aff0(),
        yes(read_sctlr() & SCTLR_M == 0),
    );
    uart.sync();

    install_vectors();

    // `SP_EL0` is installed so that the architecturally unreachable fall-through
    // past the `svc` still panics on mapped memory. The top of the boot stack is
    // mapped (there is no MMU, PA = VA), and the handler the exception enters
    // runs on `SP_EL1`: taking an exception to EL1 sets `SPSel` to 1, so this
    // value is never the stack the terminal path uses.
    let sp_el0 = addr_of!(__stack_top) as u64;
    let _ = writeln!(
        uart,
        "M2B FRAME PANIC: selecting SP_EL0 and issuing svc #0, sp_el0={sp_el0:#x}",
    );
    uart.sync();

    // SAFETY: `check_entry_state` established EL1h with a valid `SP_EL1` and DAIF
    // masked; the vector table is installed and read back; `sp_el0` is a mapped
    // address in this image's own stack. The call diverges: the `svc` traps to
    // the terminal `+0x000` slot, which prints the banner and powers off.
    unsafe { __m2bf_sp0_sync_probe(sp_el0) }
}

// --- Entry state and vectors ------------------------------------------------

fn check_entry_state() {
    if cpu::current_el() != 1 {
        panic!("M2b frame panic: the image must enter at EL1");
    }
    if cpu::sp_sel() != 1 {
        panic!("M2b frame panic: SP_EL1 must be selected (EL1h) at entry");
    }
    if cpu::mpidr_aff0() != 0 {
        panic!("M2b frame panic: only affinity 0 may run (QEMU -smp 1)");
    }
    if read_daif() & DAIF_ALL != DAIF_ALL {
        panic!("M2b frame panic: the image must run with DAIF masked");
    }
    if read_sctlr() & SCTLR_M != 0 {
        panic!("M2b frame panic: this image requires the MMU off, and it is on");
    }
}

/// Install the vector table and check the two sections `linker-panic.ld` pins.
fn install_vectors() {
    let vbar = addr_of!(__m2bf_vectors) as u64;
    if vbar != VECTORS_ADDR || vbar & 0x7ff != 0 {
        panic!(
            "M2b frame panic: vector table is at {vbar:#x}, not the 2 KiB aligned \
             contract address {VECTORS_ADDR:#x}"
        );
    }
    let record = addr_of!(__m2bf_record) as u64;
    if record != RECORD_ADDR || record & 0xf != 0 {
        panic!(
            "M2b frame panic: exception record is at {record:#x}, not the pinned, \
             aligned {RECORD_ADDR:#x}"
        );
    }
    if record + RECORD_BYTES > STACK_LO {
        panic!(
            "M2b frame panic: exception record {record:#x}+{RECORD_BYTES:#x} overlaps \
             the stack at {STACK_LO:#x}"
        );
    }
    write_vbar(vbar);
    isb();
    if read_vbar() != vbar {
        panic!("M2b frame panic: VBAR_EL1 readback does not match the installed vectors");
    }
}

// --- Terminal path ----------------------------------------------------------

/// Terminal path for every vector, reached with the slot's kind in `x0`.
///
/// It does not compare anything: by contract this *is* the fail-stop, so it
/// reports the syndrome it was entered with and stops. The gate is the runner's
/// exact-line comparison, not a check in here.
#[unsafe(no_mangle)]
extern "C" fn m2bf_unexpected(kind: u64) -> ! {
    panic!(
        "M2b frame panic: unexpected exception kind={} esr={:#x} elr={:#x} spsr={:#x}",
        kind,
        read_esr(),
        read_elr(),
        read_spsr(),
    )
}

/// Named by `__m2bf_enable_mmu` in `vectors.s`, which this image links but never
/// calls: the panic image has no regime and never turns the MMU on.
#[unsafe(no_mangle)]
extern "C" fn m2bf_mmu_already_on() -> ! {
    panic!("M2b frame panic: this image never enables the MMU")
}

// --- System-register access -------------------------------------------------

macro_rules! read_sysreg {
    ($name:ident, $register:literal) => {
        fn $name() -> u64 {
            let value: u64;
            // SAFETY: the register is readable at EL1 and has no side effect.
            unsafe {
                asm!(concat!("mrs {}, ", $register), out(reg) value,
                     options(nomem, nostack, preserves_flags));
            }
            value
        }
    };
}

read_sysreg!(read_sctlr, "sctlr_el1");
read_sysreg!(read_vbar, "vbar_el1");
read_sysreg!(read_esr, "esr_el1");
read_sysreg!(read_elr, "elr_el1");
read_sysreg!(read_spsr, "spsr_el1");
read_sysreg!(read_daif, "daif");

fn write_vbar(value: u64) {
    // SAFETY: the address is the checked 2 KiB aligned vector block; installing
    // it needs no translation and no other state.
    unsafe {
        asm!("msr vbar_el1, {vbar}", vbar = in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn isb() {
    // SAFETY: `isb` is a context-synchronization barrier with no memory operand.
    unsafe {
        asm!("isb", options(nomem, nostack, preserves_flags));
    }
}

fn yes(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// Panic banner instead of unwinding: the image links no unwinder and aborts
/// panics. The banner goes out through the reviewed M1 emergency path, the one
/// documented ambient console access, because a panic handler cannot receive the
/// `Uart` capability.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    emergency::report(PANIC_BANNER, info)
}
