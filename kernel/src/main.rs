//! Keruba M1: the composition crate.
//!
//! This crate is the whole "kernel" for milestone M1, and the claim it supports
//! is correspondingly small: on the pinned QEMU machine, one CPU boots, prints
//! one line, and powers off; a panic prints a banner instead of unwinding.
//!
//! # What M1 does *not* claim
//!
//! No userspace, no scheduler, no MMU/paging, no memory protection, no
//! interrupts, no allocation, no SMP, no drivers beyond a polled UART, no
//! security boundary of any kind, and no formal verification. It is a
//! boot-and-talk-to-the-console artifact and nothing more.
//!
//! # Structure
//!
//! * `arch_aarch64` owns every `unsafe` block, the boot entry assembly, the
//!   hardware contracts behind them, and the `Uart` capability this
//!   crate is handed at entry. `docs/boot-contract.md` is the normative text.
//! * This crate is `#![deny(unsafe_code)]` and stays that way. Exactly one item
//!   relaxes the lint, `keruba_kernel_main`, and only because
//!   `#[unsafe(no_mangle)]` is an export-name contract the linker needs — it
//!   performs no unsafe operations and contains no `unsafe` block.
#![no_std]
#![no_main]
#![deny(unsafe_code)]

use core::fmt::Write as _;
use core::panic::PanicInfo;

use arch_aarch64::console::Uart;
use arch_aarch64::{cpu, emergency, psci};

/// The line `scripts/smoke.py` matches exactly to decide that boot succeeded.
const HELLO: &str = "Hello from Keruba";

/// Panic banner. The full first line of the panic output is
/// `¡AY KERUBA! kernel panic: <message>`.
const PANIC_BANNER: &str = "¡AY KERUBA!";

/// Composition entry point, called once from the boot trampoline.
///
/// The console capability arrives as an argument: this crate never names a
/// device address and cannot create a `Uart` for itself.
///
/// `#[unsafe(no_mangle)]` fixes the symbol the boot assembly reaches through
/// `arch_aarch64::boot`; the ABI is contractually `extern "C" fn(Uart) -> !`,
/// entered with IRQs masked, one core running, `.bss` zeroed, `SP_EL1`
/// selected and a valid stack.
#[allow(unsafe_code)] // export-name attribute only; see docs/boot-contract.md
#[unsafe(no_mangle)]
pub extern "C" fn keruba_kernel_main(mut uart: Uart) -> ! {
    check_boot_contract();

    let _ = writeln!(uart, "{HELLO}");
    // Ordering only: this makes the write visible before shutdown, it does not
    // wait for the transmit FIFO to drain (see `Uart::sync`).
    uart.sync();

    panic_probe();

    psci::system_off()
}

/// Assert the narrow boot contract this milestone is written against. A
/// violation panics, so it is reported by the banner rather than silently
/// misbehaving.
fn check_boot_contract() {
    assert_eq!(
        cpu::current_el(),
        cpu::REQUIRED_EL,
        "M1 boot contract: the image must enter at EL1 (QEMU virt with \
         virtualization=off,secure=off)"
    );
    assert_eq!(
        cpu::sp_sel(),
        cpu::REQUIRED_SPSEL,
        "M1 boot contract: SP_EL1 must be selected (EL1h, SPSel = 1)"
    );
    assert_eq!(
        cpu::mpidr_aff0(),
        0,
        "M1 boot contract: only affinity 0 may run (QEMU -smp 1)"
    );
}

/// Build-time selectable panic probe (`cargo build --features panic-probe`).
#[cfg(feature = "panic-probe")]
fn panic_probe() {
    panic!("M1 panic-path probe");
}

/// No-op in a normal image.
#[cfg(not(feature = "panic-probe"))]
fn panic_probe() {}

/// Panic banner instead of unwinding: M1 links no unwinder and aborts panics.
///
/// The banner goes out through `arch_aarch64::emergency`, the one documented
/// ambient console path, because a panic handler cannot receive the `Uart`
/// capability. Writes there are bounded, so a wedged UART cannot turn a panic
/// into a hang.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    emergency::report(PANIC_BANNER, info)
}
