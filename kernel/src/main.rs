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
use arch_aarch64::{cpu, emergency};

/// The line `scripts/smoke.py` matches exactly to decide that boot succeeded.
#[cfg(not(feature = "entry-probe"))]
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

    #[cfg(feature = "entry-probe")]
    {
        entry_probe(&mut uart)
    }

    #[cfg(not(feature = "entry-probe"))]
    {
        let _ = writeln!(uart, "{HELLO}");
        // Ordering only: this makes the write visible before shutdown, it does
        // not wait for the transmit FIFO to drain (see `Uart::sync`).
        uart.sync();

        panic_probe();

        arch_aarch64::psci::system_off()
    }
}

/// M2 entry composition (`--features entry-probe`).
///
/// This is a separate, narrow profile: install the one-shot entry authority,
/// exercise the planned SVC, claim and observe the fixed timer IRQ, tear the
/// source/controller down in order, then power off. All logs that describe a
/// trap or IRQ happen here, in normal context, after the handler has returned;
/// the handler only records to bounded atomics. Any unexpected event stops the
/// path via the panic banner instead of resuming a partial state.
#[cfg(feature = "entry-probe")]
fn entry_probe(uart: &mut Uart) -> ! {
    use arch_aarch64::entry;

    let entry = entry::Entry::install();
    let _ = writeln!(uart, "M2 entry: vectors installed");
    uart.sync();

    let svc = entry.planned_svc();
    if !svc.ok() {
        panic!("M2 entry: planned svc failed: {:?}", svc);
    }
    let _ = writeln!(
        uart,
        "M2 entry: svc returned, ec={:#04x} imm={} elr_matches={} \
         regs_preserved={} spsr_ok={} resumed={}",
        svc.ec,
        svc.imm,
        yes(svc.elr_matches()),
        yes(svc.regs_preserved),
        yes(svc.spsr_ok()),
        yes(svc.resumed),
    );
    uart.sync();

    let mut timer = match entry.claim_timer() {
        Ok(timer) => timer,
        Err(error) => panic!("M2 entry: timer claim failed: {:?}", error),
    };

    let irq = match timer.arm_and_wait() {
        Ok(irq) => irq,
        Err(error) => panic!("M2 entry: timer wait failed: {:?}", error),
    };
    if !irq.ok() {
        panic!("M2 entry: timer irq record invalid: {:?}", irq);
    }
    let _ = writeln!(
        uart,
        "M2 entry: timer irq acknowledged, intid={} source_istatus={} eoi={}",
        irq.intid,
        yes(irq.source_istatus()),
        yes(irq.eoi_done),
    );
    uart.sync();

    let teardown = match timer.teardown() {
        Ok(teardown) => teardown,
        Err(error) => panic!("M2 entry: timer teardown failed: {:?}", error),
    };
    if !teardown.ok() {
        panic!("M2 entry: timer teardown incomplete: {:?}", teardown);
    }
    let _ = writeln!(
        uart,
        "M2 entry: timer teardown complete, timer_masked={} ppi_disabled={} \
         ppi_pending={} ppi_active={} group_disabled={} \
         distributor_group_disabled={} redistributor_asleep={} irq_masked={}",
        yes(teardown.timer_masked),
        yes(teardown.ppi_disabled),
        yes(teardown.ppi_pending),
        yes(teardown.ppi_active),
        yes(teardown.group_disabled),
        yes(teardown.distributor_group_disabled),
        yes(teardown.redistributor_asleep),
        yes(teardown.irq_masked),
    );
    uart.sync();

    let _ = writeln!(uart, "M2 entry: probe complete");
    uart.sync();

    #[cfg(feature = "entry-wrong-site-probe")]
    {
        // Retain a build marker in .rodata so the runner can prove this image
        // is the wrong-site build; it is never printed.
        core::hint::black_box(WRONG_SITE_BUILD_MARKER.as_bytes());
        entry::unplanned_svc_probe()
    }

    // The wrong-site probe takes precedence in an all-features build.
    #[cfg(all(feature = "entry-fault-probe", not(feature = "entry-wrong-site-probe")))]
    {
        core::hint::black_box(FAULT_BUILD_MARKER.as_bytes());
        entry::unexpected_sync_probe()
    }

    #[cfg(not(any(feature = "entry-fault-probe", feature = "entry-wrong-site-probe")))]
    {
        arch_aarch64::psci::system_off()
    }
}

/// Build markers checked by `scripts/entry_smoke.py`. They distinguish the
/// fault builds from the plain entry image; a scenario cannot pass using
/// another scenario's binary.
#[cfg(all(feature = "entry-fault-probe", not(feature = "entry-wrong-site-probe")))]
const FAULT_BUILD_MARKER: &str = "M2 entry-fault probe";
#[cfg(feature = "entry-wrong-site-probe")]
const WRONG_SITE_BUILD_MARKER: &str = "M2 entry-wrong-site probe";

/// Format a boolean as the exact `yes`/`no` token used by the entry smoke.
#[cfg(feature = "entry-probe")]
fn yes(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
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
#[cfg(all(feature = "panic-probe", not(feature = "entry-probe")))]
fn panic_probe() {
    panic!("M1 panic-path probe");
}

/// No-op in a normal image.
#[cfg(all(not(feature = "panic-probe"), not(feature = "entry-probe")))]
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
