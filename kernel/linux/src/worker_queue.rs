const OFF: usize = 0;
const START: usize = 1;
const ONLINE: usize = 2;
const STOP: usize = 3;
const PARKED: usize = 4;

use exchange::Work;
worker_cycle_source!(worker_data, worker_step);

struct Engine<'a> {
    tick: &'a mut crate::Tick,
    #[cfg(not(keruba_x86))]
    root: &'a mut Table,
    #[cfg(all(not(keruba_x86), any(feature = "bootstrap", keruba_runtime)))]
    idle: u64,
}

impl Engine<'_> {
    fn arm(&mut self) {
        self.tick.arm_quantum();
    }

    fn now(&self) -> u64 {
        nanos()
    }

    fn enter(&mut self, regs: &mut Registers) -> bool {
        // SAFETY: the worker has installed the table from the request.
        // CPU 0 holds the reservation. Any paired entry has distinct
        // registers and nobody edits translations until collection.
        unsafe { run_user(regs) }
    }

    fn acknowledge(&mut self) {
        self.tick.acknowledge();
    }

    fn stop(&mut self) {
        self.tick.stop();
    }

    fn reply(&mut self, work: Work<'_, Packet>) {
        work.finish();
    }
}

#[repr(align(128))]
struct Mailbox {
    control: AtomicUsize,
    packet: Exchange<Packet>,
}

fn wait_until(done: impl Fn() -> bool) {
    let start = nanos();
    while !done() {
        healthy();
        assert!(
            nanos().saturating_sub(start) < 10_000_000_000,
            "secondary timeout"
        );
        core::hint::spin_loop();
    }
}

static MAIL: [Mailbox; CPUS] = [const {
    Mailbox {
        control: AtomicUsize::new(OFF),
        packet: Exchange::new(),
    }
}; CPUS];
pub(in crate::memory) fn post(ticket: Ticket, table: u64, regs: Registers) {
    let mail = &MAIL[ticket.cpu];
    assert_eq!(mail.control.load(Acquire), ONLINE);
    let packet = Packet {
        ticket,
        table,
        regs,
        slice: Slice::default(),
    };
    assert!(mail.packet.post(packet), "busy mailbox");
    notify(ticket.cpu);
}

pub(in crate::memory) fn await_trap(cpu: usize) {
    wait_until(|| MAIL[cpu].packet.returned());
}

pub(in crate::memory) fn complete(cpu: usize) -> Option<(Ticket, Registers, Slice)> {
    let packet = MAIL[cpu].packet.collect()?;
    Some((packet.ticket, packet.regs, packet.slice))
}

pub(in crate::memory) fn park(count: usize) {
    for (cpu, mail) in MAIL.iter().enumerate().take(count).skip(1) {
        assert_eq!(mail.control.load(Acquire), ONLINE);
        assert!(mail.packet.empty());
        mail.control.store(STOP, Release);
        notify(cpu);
        wait_until(|| mail.control.load(Acquire) == PARKED);
    }
}
