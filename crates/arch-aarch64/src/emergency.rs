//! The panic banner: the one unavoidable ambient path in M1.
//!
//! A `#[panic_handler]` takes no arguments, so it cannot be handed the `Uart`
//! capability that [`crate::console`] otherwise requires. There are exactly
//! three properties that make re-claiming the device here sound, and they are
//! preconditions of this module:
//!
//! 1. **There is one PL011 instance at one fixed physical address.** No other
//!    code in M1 hands out or uses a different console, so "the console" is a
//!    single, statically known device.
//! 2. **M1 runs on one core** (`-smp 1`, non-boot cores parked in `_start`), so
//!    a panic cannot race another writer for the device.
//! 3. **The device is already programmed** by `Uart::claim` before any code that
//!    can panic runs, which is why this path does not reprogram it: a FIFO
//!    reset could throw away the bytes that explain the panic.
//!
//! This module is deliberately the *only* place outside `console.rs` that can
//! name a raw console handle, and it does exactly one thing: write the banner
//! and stop the machine. It is not a logging facility and it must not grow
//! into one.

use core::fmt::Write as _;
use core::panic::PanicInfo;

/// Print `<banner> kernel panic: <message>` (plus the source location when the
/// compiler recorded one), order the writes, and shut the machine down.
///
/// Diverges: a panic never returns in M1, because there is nothing to return
/// to and no unwinder linked.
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

    // Ordering only (no drain); see `Uart::sync`.
    out.sync();
    crate::psci::system_off()
}
