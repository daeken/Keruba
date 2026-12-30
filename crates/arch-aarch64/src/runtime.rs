//! AArch64 userspace platform drivers. The boot CPU initializes the distributor
//! and UART. Each CPU owns its timer, and the EL0 exception entry masks IRQs
//! before returning to EL1 Rust.

use core::marker::PhantomData;

use crate::{console::Uart, entry::EntryError, gic, timer::Timer};

/// The timer and CPU interface of the CPU that claimed this token.
pub struct Tick(Timer, PhantomData<*mut ()>);

/// # Safety
/// The caller must be the unique boot entry on CPU 0 at EL1, with DAIF masked,
/// PL011 and the GIC in the same Device mapping as the entry probe, the other
/// CPUs off, and no competing driver or probe in this boot.
pub unsafe fn claim() -> Result<(Uart, Tick), EntryError> {
    let uart = Uart::claim();
    let timer = Timer::claim()?;
    gic::init_timer_irq()?;
    timer.arm();
    Ok((uart, Tick(timer, PhantomData)))
}

/// Claim a secondary CPU's local timer and leave it disabled until first use.
///
/// # Safety
/// Call once on the specified CPU at EL1 on the pinned QEMU `virt-10.0`
/// profile with DAIF masked and the GIC mapped as Device memory. CPU 0 must
/// have completed [`claim`] before starting this CPU. Keep the token on the
/// claiming CPU and DAIF masked while using it in EL1 Rust.
pub unsafe fn claim_secondary(cpu: usize) -> Result<Tick, EntryError> {
    if !(1..=3).contains(&cpu) || gic::current_affinity() != cpu as u64 {
        return Err(EntryError::RedistributorAffinity);
    }
    let timer = Timer::claim()?;
    gic::init_secondary_timer_irq(cpu)?;
    Ok(Tick(timer, PhantomData))
}

impl Tick {
    /// Idle the boot CPU after a full round of blocked tasks. PL011 and the
    /// optional VirtIO queues are polled, so cap this pause at one short tick.
    /// A masked IRQ wakes WFI here without ever entering a kernel IRQ vector.
    pub fn idle(&mut self) {
        self.wait(false);
    }

    /// A worker publishes its completion before SEV. Wake promptly for
    /// that event while retaining a polling deadline for UART and VirtIO.
    pub fn wait_for_worker(&mut self) {
        self.wait(true);
    }

    fn wait(&mut self, event: bool) {
        self.0.arm_short();
        // SAFETY: claim established the local QEMU timer and GIC. The
        // scheduler still holds the unique token with DAIF masked. Either
        // wait can return early, so check the controller before issuing EOI.
        unsafe {
            if event {
                core::arch::asm!("dsb sy", "wfe", options(nostack, preserves_flags))
            } else {
                core::arch::asm!("dsb sy", "wfi", options(nostack, preserves_flags))
            }
        }
        let id = gic::acknowledge();
        self.0.arm();
        if id != 1023 {
            assert_eq!(id, gic::TIMER_INTID, "unexpected idle IRQ");
            gic::end(id);
        }
    }

    /// Complete the scheduled EL0 quantum. No handler callback into the kernel.
    pub fn acknowledge(&mut self) {
        let id = gic::acknowledge();
        assert_eq!(id, gic::TIMER_INTID, "unexpected IRQ");
        self.0.arm();
        gic::end(id);
    }

    /// Start a fresh ~2 ms quantum immediately before entering EL0.
    pub fn arm_quantum(&mut self) {
        self.0.arm_short();
    }

    /// Disable this CPU's physical timer before parking it.
    pub fn stop(&mut self) {
        crate::timer::disable();
        assert_eq!(crate::timer::control() & crate::timer::CTL_ENABLE, 0);
    }
}
