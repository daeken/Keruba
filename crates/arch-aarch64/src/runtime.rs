//! The AArch64 userspace image reuses the one-PE platform drivers. Interrupts
//! can arrive only while running EL0. Entry masks them before returning to Rust.

use crate::{console::Uart, entry::EntryError, gic, timer::Timer};

pub struct Tick(Timer);

/// # Safety
/// The caller must be the unique boot entry on the sole PE, with DAIF masked,
/// PL011 and the GIC in the same Device mapping as the entry probe, firmware
/// unused and no competing driver or probe in this boot.
pub unsafe fn claim() -> Result<(Uart, Tick), EntryError> {
    let uart = Uart::claim();
    let timer = Timer::claim()?;
    gic::init_timer_irq()?;
    timer.arm();
    Ok((uart, Tick(timer)))
}

impl Tick {
    /// Yield the only PE after a full round of blocked tasks. PL011 and the
    /// optional VirtIO queues are polled, so cap this pause at one short tick.
    /// A masked IRQ wakes WFI here without ever entering a kernel IRQ vector.
    pub fn idle(&mut self) {
        self.0.arm_poll();
        // SAFETY: claim established the QEMU single-PE timer and GIC. The
        // scheduler still holds the unique token with DAIF masked. WFI can
        // also return early, so check the controller before issuing EOI.
        unsafe { core::arch::asm!("dsb sy", "wfi", options(nostack, preserves_flags)) };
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
}
