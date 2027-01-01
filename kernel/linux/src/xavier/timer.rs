//! Each CPU owns its physical timer and banked GICv2 CPU interface.
//! IRQs stay masked throughout EL1, including the bounded startup test.
use super::{GICC, GICD, asm, counter, counter_hz, cpu, read, write, write_volatile};

const TIMER: u32 = 30;
const IAR: usize = GICC + 0x0c;
const EOIR: usize = GICC + 0x10;
const SPURIOUS: u32 = 1023;

pub struct Tick {
    quantum: u64,
    preemptions: u64,
}

impl Tick {
    pub(super) fn claim(primary: bool) -> Self {
        let mut tick = Self {
            quantum: counter_hz() / 500,
            preemptions: 0,
        };
        tick.stop();
        // Enable only our PPI. Retain the firmware's interrupt grouping and
        // trigger mode. No SPIs, other CPUs' registers or secure state.
        write(GICD + 0x180, 1 << TIMER);
        write(GICD + 0x280, 1 << TIMER);
        // SAFETY: GICD_IPRIORITYR supports byte access. Touch one PPI.
        unsafe { write_volatile((GICD + 0x400 + TIMER as usize) as *mut u8, 0x20) };
        write(GICD + 0x100, 1 << TIMER);
        if primary {
            write(GICD, 1);
        }
        write(GICC + 4, 0x80); // PMR
        write(GICC, 1); // Enable, EOI also deactivates.
        tick.arm_quantum();
        let start = counter();
        while !tick.take() {
            assert!(
                counter().wrapping_sub(start) < counter_hz() / 4,
                "no timer PPI"
            );
            core::hint::spin_loop();
        }
        // On a single CPU the dispatcher expects a periodic source. Leave
        // it armed across syscalls, and rearm on every timer return or idle.
        if primary {
            tick.arm_quantum();
        }
        tick
    }

    fn take(&mut self) -> bool {
        let ack = read(IAR);
        let id = ack & 1023;
        if id == SPURIOUS {
            return false;
        }
        assert_eq!(id, TIMER, "unexpected GIC interrupt");
        self.stop();
        write(EOIR, ack);
        true
    }

    pub fn acknowledge(&mut self) {
        // A pending level may have disappeared before reading IAR.
        if self.take() {
            self.preemptions += 1;
        }
        self.arm_quantum();
    }

    pub fn preemptions(&self) -> u64 {
        self.preemptions
    }

    pub fn arm_quantum(&mut self) {
        // SAFETY: the physical timer is local to the owning CPU. The EL2
        // entry enabled access. The 2 ms interval fits a signed TVAL.
        unsafe {
            asm!("msr cntp_tval_el0, {}", "msr cntp_ctl_el0, {}", "isb",
                in(reg) self.quantum, in(reg) 1u64, options(nostack));
        }
    }

    pub fn idle(&mut self) {
        self.arm_quantum();
        // SAFETY: the startup test observed this PPI. It wakes WFI even
        // with DAIF.I set. Recheck IAR on early or spurious wakeups.
        unsafe { asm!("dsb sy", "wfi", options(nostack)) }
        self.take();
        self.arm_quantum();
    }

    pub fn wait_for_worker(&mut self) {
        // The worker sends SEV, but a masked physical interrupt need not
        // wake WFE. Bound the poll interval with the tested timer and WFI.
        self.idle();
    }

    pub fn stop(&mut self) {
        // SAFETY: mask and disable only this CPU's timer.
        unsafe { asm!("msr cntp_ctl_el0, {}", "isb", in(reg) 2u64, options(nostack)) }
        cpu::full_barrier();
    }
}
