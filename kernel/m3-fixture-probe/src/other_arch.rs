//! Not the M3 fixture probe: the artifact this bin becomes when it is built for
//! a target other than AArch64.
//!
//! Cargo cannot restrict a `[[bin]]` to one target and `--all-features` builds
//! every bin, so a non-AArch64 build has to link. This stub is never built,
//! booted or accepted by any script. It contains no M3 fixture code, no EL0
//! transition and no page generation.

// The crate denies `unsafe_code`; an exported no-mangle entry point and the
// naked assembly form need the compiler's `unsafe(...)` attributes, which the
// lint reports. The allowance is scoped to this inert stub: nothing here is ever
// the image, and the AArch64 image keeps the crate-level denial.
#![allow(unsafe_code)]

use core::panic::PanicInfo;

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    core::arch::naked_asm!("2: jmp 2b")
}

#[cfg(not(target_arch = "x86_64"))]
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
