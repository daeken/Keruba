//! ARM generic timer: the non-secure EL1 physical timer.
//!
//! The pinned QEMU `virt-10.0` profile routes this timer as PPI 14, which is
//! GIC INTID 30. Only the EL1 physical timer is used: no virtual timer, no
//! event stream, no counter frequency change.
//!
//! The module is private to the crate; the composition crate cannot reach the
//! timer except through the one `entry::TimerIrq` token. `control` and `disable`
//! are also used by the fixed entry handler, which must be able to inspect and
//! mask the source it acknowledges without owning a normal-context token.

use core::arch::asm;

/// `CNTP_CTL_EL0.ENABLE`: timer condition is enabled.
pub(crate) const CTL_ENABLE: u64 = 1 << 0;
/// `CNTP_CTL_EL0.IMASK`: timer interrupt is masked.
pub(crate) const CTL_IMASK: u64 = 1 << 1;
/// `CNTP_CTL_EL0.ISTATUS`: the timer condition is met (read-only).
pub(crate) const CTL_ISTATUS: u64 = 1 << 2;

/// One timer instance, claimed by `entry::Entry::claim_timer`.
///
/// The handle carries the frequency read at claim time and is the only way to
/// arm the source. It is not `Copy`: arming is a one-shot transition in this
/// probe.
pub(crate) struct Timer {
    frequency: u64,
}

impl Timer {
    /// Read the counter frequency and leave the timer disabled.
    pub(crate) fn claim() -> Result<Timer, crate::entry::EntryError> {
        let frequency = read_cntfrq();
        if frequency == 0 {
            return Err(crate::entry::EntryError::TimerFrequencyUnavailable);
        }
        write_ctl(CTL_IMASK);
        isb();
        Ok(Timer { frequency })
    }

    /// Ticks the probe may wait for the one IRQ: one second at the claimed
    /// rate. The wait is a normal-context deadline, not an IRQ or wakeup.
    pub(crate) fn wait_budget(&self) -> u64 {
        self.frequency.max(1)
    }

    /// Arm the timer about 20 ms in the future with interrupts unmasked.
    pub(crate) fn arm(&self) {
        // A divisor keeps the smoke test short without making the timer a
        // scheduling policy: this is the one-shot source used by the probe.
        let ticks = (self.frequency / 50).max(1);
        write_tval(ticks);
        write_ctl(CTL_ENABLE);
        isb();
    }

    /// Short wakeup for the polled devices in the userspace profile.
    pub(crate) fn arm_poll(&self) {
        write_tval((self.frequency / 500).max(1));
        write_ctl(CTL_ENABLE);
        isb();
    }
}

/// Read `CNTPCT_EL0`, the physical counter used for normal-context deadlines.
///
/// The counter advances whether or not an interrupt is ever delivered, which
/// is what makes the IRQ wait bounded without relying on `wfi` wakeups.
pub(crate) fn counter() -> u64 {
    let value: u64;
    // SAFETY: `CNTPCT_EL0` is a read-only counter at EL1 with no side effect.
    unsafe {
        asm!("mrs {}, cntpct_el0", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

/// Read `CNTP_CTL_EL0` (used by the fixed IRQ handler and by teardown).
pub(crate) fn control() -> u64 {
    let value: u64;
    // SAFETY: `CNTP_CTL_EL0` is readable at EL1, has no memory operand, and
    // reports the EL1 physical timer state of the only core in the profile.
    unsafe {
        asm!("mrs {}, cntp_ctl_el0", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

/// Mask and disable the timer source. Idempotent.
pub(crate) fn disable() {
    write_ctl(CTL_IMASK);
    isb();
}

fn read_cntfrq() -> u64 {
    let value: u64;
    // SAFETY: `CNTFRQ_EL0` is a read-only counter frequency register at EL1.
    unsafe {
        asm!("mrs {}, cntfrq_el0", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn write_tval(ticks: u64) {
    // SAFETY: writing `CNTP_TVAL_EL0` at EL1 programs the physical timer of
    // the only core in the profile; no memory operand is involved.
    unsafe {
        asm!("msr cntp_tval_el0, {}", in(reg) ticks,
             options(nomem, nostack, preserves_flags));
    }
}

fn write_ctl(value: u64) {
    // SAFETY: `CNTP_CTL_EL0` is writable at EL1 and only controls this core's
    // EL1 physical timer.
    unsafe {
        asm!("msr cntp_ctl_el0, {}", in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn isb() {
    // SAFETY: `isb` is a context-synchronization barrier with no memory operand
    // and cannot fault at EL1.
    unsafe {
        asm!("isb", options(nomem, nostack, preserves_flags));
    }
}
