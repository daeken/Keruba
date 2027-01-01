//! The only cross-CPU exchange. CPU 0 retains all capabilities. A worker
//! receives register values and the descriptor of an immutable user table,
//! never a reference into the scheduler or the memory service.
use super::super::{
    Slice,
    handoff::{CPUS, Ticket},
};
use super::{Registers, cpu, nanos, run_user, switch_root};
use core::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Release, SeqCst},
};
#[path = "../exchange.rs"]
mod exchange;
use exchange::Exchange;
static IDLE: AtomicU64 = AtomicU64::new(0);
include!("../worker_queue.rs");

// A short spin covers back-to-back dispatches without an IPI. Once idle,
// each AP sleeps with its one-shot timer stopped until CPU 0 posts or parks it.
static SLEEPING: [AtomicBool; CPUS] = [const { AtomicBool::new(false) }; CPUS];

fn notify(cpu: usize) {
    // Publish the task or STOP before consuming the waiter's announcement.
    // Both sides RMW the same flag. If this swap comes first, the worker's
    // recheck observes our publication. Otherwise the IPI wakes its HLT.
    if SLEEPING[cpu].swap(false, SeqCst) {
        cpu::wake_ap(cpu);
    }
}

fn wait(cpu: usize, mail: &Mailbox) {
    SLEEPING[cpu].swap(true, SeqCst);
    if mail.control.load(Acquire) == ONLINE && (mail.packet.empty() || mail.packet.returned()) {
        cpu::wait_for_interrupt();
    }
    SLEEPING[cpu].store(false, Release);
}
pub(in crate::memory) fn healthy() {
    // Any kernel panic takes the entire q35 guest down.
}
pub(super) fn start(count: usize, idle: u64) {
    IDLE.store(idle, Release);
    for (i, mail) in MAIL.iter().enumerate().take(count).skip(1) {
        assert_eq!(mail.control.load(Acquire), OFF);
        mail.control.store(START, Release);
        cpu::start_ap(i);
        wait_until(|| mail.control.load(Acquire) == ONLINE);
    }
}

pub(super) fn secondary(cpu: usize) -> ! {
    let mail = &MAIL[cpu];
    assert_eq!(mail.control.load(Acquire), START);
    let idle = IDLE.load(Acquire);
    switch_root(idle);
    // SAFETY: the AP stub has selected this CPU's private stack. The
    // bootstrap CPU waits for ONLINE before assigning any user context.
    let mut tick = unsafe { cpu::init(cpu) };
    tick.stop();
    mail.control.store(ONLINE, Release);
    let mut spins = 0;
    loop {
        if mail.control.load(Acquire) == STOP {
            assert!(mail.packet.empty());
            tick.stop();
            mail.control.store(PARKED, Release);
            cpu::park()
        }
        let Some(mut work) = mail.packet.begin() else {
            if spins < 128 {
                spins += 1;
                core::hint::spin_loop();
            } else {
                wait(cpu, mail);
            }
            continue;
        };
        spins = 0;
        let packet = &mut work.value;
        assert_eq!(packet.ticket.cpu, cpu);
        switch_root(packet.table);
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
        // Drain user accesses and complete local invalidation before
        // making the context available for migration or revocation.
        switch_root(idle);
        packet.slice = Slice {
            start,
            end,
            released: nanos(),
            irq,
        };
        work.finish();
    }
}
