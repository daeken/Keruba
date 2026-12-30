//! PSCI `SYSTEM_OFF` and `CPU_ON` on the HVC conduit (QEMU `virt` default).
//!
//! The machine hands PSCI to the guest at EL1 over `hvc`: `x0` carries the
//! function id, returns go in `x0..x3`. `SYSTEM_OFF` does not return on a
//! conforming implementation, but a wrong conduit (`smc` machine, missing
//! PSCI) can either return or trap, so the fallback is a documented park and
//! the smoke test never assumes the process exits.

use crate::cpu;

/// `PSCI_SYSTEM_OFF` (SMC32/HVC32 function id).
const PSCI_SYSTEM_OFF: u64 = 0x8400_0008;

/// `PSCI_CPU_ON` (SMC64/HVC64 function id).
const PSCI_CPU_ON: u64 = 0xc400_0003;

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

/// Start the CPU with the given MPIDR affinity at a physical entry address.
/// The secondary receives `context` in `x0`. Success means PSCI accepted the
/// request. An error holds the PSCI status.
///
/// # Safety
/// This requires an EL1 caller on the pinned QEMU profile with PSCI over HVC.
/// `entry` must be a valid, aligned AArch64 secondary entry that establishes
/// its own execution context. The caller must initialize all state the new
/// CPU needs before this call and keep it valid while the CPU uses it.
pub unsafe fn cpu_on(affinity: usize, entry: usize, context: usize) -> Result<(), i32> {
    cpu::full_barrier();
    let status: u64;
    // SAFETY: the caller establishes the PSCI conduit and secondary entry.
    // HVC64 passes the target affinity, entry and context in x1..x3. PSCI
    // returns the signed 32-bit status in x0 and may clobber x1..x3.
    unsafe {
        core::arch::asm!(
            "hvc #0",
            inout("x0") PSCI_CPU_ON => status,
            inout("x1") affinity => _,
            inout("x2") entry => _,
            inout("x3") context => _,
        );
    }
    let status = status as i32;
    if status == 0 { Ok(()) } else { Err(status) }
}
