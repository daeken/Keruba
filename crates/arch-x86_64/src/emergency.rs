//! The panic banner: the one unavoidable ambient path in the x86-64 probe.
//!
//! A `#[panic_handler]` takes no arguments, so it cannot be handed the `Uart`
//! capability that [`crate::console`] otherwise requires. Exactly the same three
//! properties that justify `arch-aarch64::emergency` apply here:
//!
//! 1. **There is one COM1 instance at one fixed I/O port.** No other code in the
//!    probe hands out or uses a different console, so "the console" is a single,
//!    statically known device.
//! 2. **One CPU runs** (`-smp 1`; no application processor is ever started, so
//!    there is no second writer).
//! 3. **The device is already programmed** by `Uart::claim` before any code that
//!    can panic runs, which is why this path does not reprogram it: a FIFO reset
//!    could throw away the bytes that explain the panic.
//!
//! This module is deliberately the only place outside `console.rs` that can name
//! a raw console handle, and it does exactly one thing: write the banner and
//! stop the machine.

use core::fmt::Write as _;
use core::panic::PanicInfo;

/// Print `<banner> kernel panic: <message>` (plus the source location when the
/// compiler recorded one), order the writes, and stop QEMU with
/// [`crate::exit::EXIT_PANIC`].
///
/// Diverges: a panic never returns in this probe, because there is nothing to
/// return to and no unwinder linked.
pub fn report(banner: &str, info: &PanicInfo<'_>) -> ! {
    let uart = crate::console::Uart::reclaim_for_emergency();
    let mut out = uart;

    let _ = writeln!(out, "{banner} kernel panic: {}", info.message());
    if let Some(location) = info.location() {
        let _ = writeln!(
            out,
            "  at {}:{}:{}",
            location.file(),
            location.line(),
            location.column()
        );
    }

    // Bounded transmit-empty wait and ordering point; see `Uart::sync`.
    out.sync();
    crate::exit::qemu_exit(crate::exit::EXIT_PANIC)
}
