//! PSCI `SYSTEM_OFF` on the HVC conduit (QEMU `virt` default).
//!
//! The machine hands PSCI to the guest at EL1 over `hvc`: `x0` carries the
//! function id, returns go in `x0..x3`. `SYSTEM_OFF` does not return on a
//! conforming implementation, but a wrong conduit (`smc` machine, missing
//! PSCI) can either return or trap, so the fallback is a documented park and
//! the smoke test never assumes the process exits.

use crate::cpu;

/// `PSCI_SYSTEM_OFF` (SMC32/HVC32 function id).
const PSCI_SYSTEM_OFF: u64 = 0x8400_0008;

/// Ask the platform to power the machine off; park if it does not.
pub fn system_off() -> ! {
    // Ordering: every console write issued so far must be visible before the
    // machine can disappear.
    cpu::full_barrier();

    // SAFETY: `hvc #0` at EL1 is the documented PSCI conduit on the pinned
    // machine. `x0` is the function id; `x1..x3` are declared as clobbered
    // because the PSCI return values land there. The call has no memory
    // operand of its own (the hypervisor reads only registers), and a trapping
    // `hvc` takes an exception that M1 does not handle — in that case the core
    // stops rather than continuing with corrupt state, which is why the smoke
    // test treats "no clean exit" as a timeout rather than a pass.
    unsafe {
        core::arch::asm!(
            "hvc #0",
            inout("x0") PSCI_SYSTEM_OFF => _,
            out("x1") _,
            out("x2") _,
            out("x3") _,
        );
    }

    // Reached only if PSCI declined; never continue past a failed shutdown.
    cpu::park()
}
