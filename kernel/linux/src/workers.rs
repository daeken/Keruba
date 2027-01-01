//! The only cross-CPU exchange. CPU 0 retains all capabilities. A worker
//! receives register values and the descriptor of an immutable user table,
//! never a reference into the scheduler or the memory service.
use super::super::{
    Slice,
    handoff::{CPUS, Ticket},
};
#[cfg(keruba_xavier)]
use super::runtime;
#[cfg(any(feature = "bootstrap", keruba_runtime))]
use super::switch_user;
use super::{Registers, Table, ZERO, enable_mmu, nanos, run_user};
#[cfg(not(any(feature = "bootstrap", keruba_runtime)))]
use super::{clear, publish};
use arch_aarch64::cpu;
#[cfg(not(keruba_xavier))]
use arch_aarch64::{psci, runtime};
use core::{
    arch::asm,
    ptr::addr_of_mut,
    sync::atomic::{
        AtomicUsize,
        Ordering::{Acquire, Release},
    },
};

#[path = "exchange.rs"]
mod exchange;
use exchange::Exchange;

unsafe extern "C" {
    fn linux_secondary_start();
}

include!("worker_queue.rs");
fn notify(_cpu: usize) {
    // SAFETY: complete the store before sending an event. WFE may
    // return spuriously, so it is always paired with an acquire loop.
    unsafe { asm!("dsb ishst", "sev", options(nostack)) };
}

static FAILED: AtomicUsize = AtomicUsize::new(0);
static mut ROOTS: [Table; CPUS] = [ZERO; CPUS];

pub(super) fn fail() -> ! {
    FAILED.store(super::cpu_index().max(1), Release);
    cpu::park()
}

pub(in crate::memory) fn healthy() {
    assert_eq!(FAILED.load(Acquire), 0, "secondary failure");
}

/// CPU 0 only. The issuer has validated the platform and completed all
/// shared mappings. Each root is handed over exactly once.
pub(super) unsafe fn start(count: usize, idle: u64, ram: u64) {
    for (i, mail) in MAIL.iter().enumerate().take(count).skip(1) {
        assert_eq!(mail.control.load(Acquire), OFF);
        // SAFETY: this CPU is still off. Other workers own disjoint roots.
        let root = unsafe { &mut *addr_of_mut!(ROOTS[i]) };
        root.set(0, idle);
        root.set(super::layout::RAM.start >> 30, ram);
        mail.control.store(START, Release);
        #[cfg(keruba_xavier)]
        {
            runtime::publish_boot(root);
            runtime::publish_boot(mail);
            // SAFETY: the FDT admitted this affinity and the primary has
            // published this worker's private root and stack for first use.
            unsafe { runtime::cpu_on(i, linux_secondary_start as *const () as usize) }
                .unwrap_or_else(|error| panic!("PSCI CPU_ON cpu={i} status={error}"));
        }
        #[cfg(not(keruba_xavier))]
        // SAFETY: PSCI publishes the root and enters the stack-setting
        // assembly stub with this CPU's validated affinity as context.
        unsafe { psci::cpu_on(i, linux_secondary_start as *const () as usize, i) }
            .expect("PSCI CPU_ON");
        wait_until(|| mail.control.load(Acquire) == ONLINE);
    }
}

impl Engine<'_> {
    fn current(&self) -> u64 {
        self.root.get(0)
    }

    fn switch(&mut self, table: u64) {
        #[cfg(any(feature = "bootstrap", keruba_runtime))]
        switch_user(self.root, table, self.idle);
        #[cfg(not(any(feature = "bootstrap", keruba_runtime)))]
        {
            clear(self.root, 0);
            self.root.set(0, table);
            publish();
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn linux_secondary(cpu: usize) -> ! {
    // SAFETY: the entry stub checked MPIDR, EL, context and bounds. PSCI
    // completed the boot CPU's stores before starting us. This root and
    // stack are ours until poweroff and retain their physical addresses.
    let base = unsafe { addr_of_mut!(ROOTS[cpu]) };
    unsafe { enable_mmu(base as u64) };
    let mail = &MAIL[cpu];
    assert_eq!(mail.control.load(Acquire), START);
    let root = unsafe { &mut *base };
    let idle = root.get(0);
    // SAFETY: unique secondary bootstrap, DAIF masked, distributor ready.
    let mut tick = unsafe { runtime::claim_secondary(cpu) }.expect("secondary timer");
    mail.control.store(ONLINE, Release);
    loop {
        if mail.control.load(Acquire) == STOP {
            assert!(mail.packet.empty());
            assert_eq!(root.get(0), idle);
            tick.stop();
            cpu::full_barrier();
            mail.control.store(PARKED, Release);
            cpu::park()
        }
        let Some(work) = mail.packet.begin() else {
            // SAFETY: no EL0 context is active. The event is a hint.
            unsafe { asm!("wfe", options(nostack)) }
            continue;
        };
        let mut engine = Engine {
            root,
            tick: &mut tick,
            #[cfg(any(feature = "bootstrap", keruba_runtime))]
            idle,
        };
        assert!(
            serve_packet(cpu, idle, &mut engine, work),
            "invalid worker transition"
        );
        notify(0);
    }
}
