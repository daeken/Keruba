//! The x86-64 probe body: everything this bin does when it is built for
//! `x86_64`. `main.rs` selects this module and explains why it is a module.
use core::fmt::Write as _;
use core::panic::PanicInfo;

use arch_x86_64::boot::{self, BootFacts};
use arch_x86_64::console::Uart;
use arch_x86_64::{cpu, emergency, exit};

/// The line `scripts/x86_smoke.py` matches exactly to decide that boot
/// succeeded.
const HELLO: &str = "Hello from Keruba";

/// Panic banner. The full first line of the panic output is
/// `¡AY KERUBA! kernel panic: <message>`.
const PANIC_BANNER: &str = "¡AY KERUBA!";

/// The exact panic message of the probe build, and the string the smoke test
/// uses to prove an image is (or is not) the probe build.
#[cfg(feature = "panic-probe")]
const PANIC_PROBE_MARKER: &str = "x86-64 boot panic-path probe";

/// Composition entry point, called once from the boot trampoline.
///
/// The console capability arrives as an argument: this crate never names a port,
/// register or device address and cannot create a `Uart` for itself.
///
/// `#[unsafe(no_mangle)]` fixes the symbol the boot assembly reaches through
/// `arch_x86_64::boot`; the ABI is contractually `extern "C" fn(BootFacts,
/// Uart) -> !`, entered in 64-bit mode with interrupts masked, one CPU running,
/// `.bss` zeroed and a valid stack.
#[allow(unsafe_code)] // export-name attribute only; see docs/x86-boot-contract.md
#[unsafe(no_mangle)]
pub extern "C" fn keruba_kernel_main(facts: BootFacts, mut uart: Uart) -> ! {
    check_boot_contract(&facts);

    let _ = writeln!(uart, "{HELLO}");
    // Bounded transmit-empty wait and ordering point; this does not prove the
    // bytes left the machine, it makes the exit request follow them.
    uart.sync();

    panic_probe();

    exit::qemu_exit(exit::EXIT_NORMAL)
}

/// Assert the narrow boot contract this probe is written against. A violation
/// panics, so it is reported by the banner and the panic exit code rather than
/// silently misbehaving.
fn check_boot_contract(facts: &BootFacts) {
    assert!(
        facts.entry_cr0 & boot::CR0_PE != 0,
        "x86-64 boot contract: the loader must enter in 32-bit protected mode \
         (CR0.PE = 1)"
    );
    assert!(
        facts.entry_cr0 & boot::CR0_PG == 0,
        "x86-64 boot contract: the loader must enter with paging off (CR0.PG = 0)"
    );
    assert!(
        facts.start_info != 0 && facts.start_info % 4 == 0,
        "x86-64 boot contract: the PVH handoff must provide an aligned \
         start_info address (its contents are not read)"
    );
    assert!(
        cpu::in_long_mode(),
        "x86-64 boot contract: boot.s must leave the CPU in IA-32e long mode"
    );
    assert!(
        cpu::long_mode_supported(),
        "x86-64 boot contract: CPUID must report 64-bit support"
    );
    assert!(
        !cpu::interrupts_enabled(),
        "x86-64 boot contract: interrupts must stay masked for the whole probe"
    );
}

/// Build-time selectable panic probe (`--features x86-boot,panic-probe`).
#[cfg(feature = "panic-probe")]
fn panic_probe() {
    // Retain the marker in .rodata even if the panic message were folded, so the
    // smoke test can prove which build it booted before booting it.
    core::hint::black_box(PANIC_PROBE_MARKER.as_bytes());
    panic!("{PANIC_PROBE_MARKER}");
}

/// No-op in a normal image.
#[cfg(not(feature = "panic-probe"))]
fn panic_probe() {}

/// Panic banner instead of unwinding: the probe links no unwinder and aborts
/// panics.
///
/// The banner goes out through `arch_x86_64::emergency`, the one documented
/// ambient console path, because a panic handler cannot receive the `Uart`
/// capability. Writes there are bounded, so a wedged UART cannot turn a panic
/// into a hang.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    emergency::report(PANIC_BANNER, info)
}
