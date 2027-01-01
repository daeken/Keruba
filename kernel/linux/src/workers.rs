//! The only cross-CPU exchange. CPU 0 retains all capabilities. A worker
//! receives register values and the descriptor of an immutable user table,
//! never a reference into the scheduler or the memory service.
use super::super::{
    Slice,
    handoff::{CPUS, Ticket},
};
use super::{Registers, Table, ZERO, clear, enable_mmu, nanos, publish, run_user};
use arch_aarch64::{cpu, psci, runtime};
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
    FAILED.store(cpu::mpidr_aff0() as usize, Release);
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
        root.set(1, ram);
        mail.control.store(START, Release);
        // SAFETY: PSCI publishes the root and enters the stack-setting
        // assembly stub with this CPU's validated affinity as context.
        unsafe { psci::cpu_on(i, linux_secondary_start as *const () as usize, i) }
            .expect("PSCI CPU_ON");
        wait_until(|| mail.control.load(Acquire) == ONLINE);
    }
}

fn switch(root: &mut Table, table: u64) {
    clear(root, 0);
    root.set(0, table);
    publish();
    assert_eq!(root.get(0), table);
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
        let Some(mut work) = mail.packet.begin() else {
            // SAFETY: no EL0 context is active. The event is a hint.
            unsafe { asm!("wfe", options(nostack)) }
            continue;
        };
        let packet = &mut work.value;
        assert_eq!(packet.ticket.cpu, cpu);
        switch(root, packet.table);
        tick.arm_quantum();
        let start = nanos();
        // SAFETY: CPU 0 holds the reservation. A paired user entry
        // has its own registers. Neither the dispatcher nor a worker
        // may edit translations or borrow user data until collection.
        let irq = unsafe { run_user(&mut packet.regs) };
        let end = nanos();
        if irq {
            tick.acknowledge();
        }
        tick.stop();
        // Drain EL0 accesses and complete local invalidation before
        // making the context available for migration or revocation.
        switch(root, idle);
        packet.slice = Slice {
            start,
            end,
            released: nanos(),
            irq,
        };
        work.finish();
        notify(0);
    }
}
