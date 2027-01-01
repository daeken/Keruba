//! Drive a real exchange through the same cycle as both secondary CPUs.
use super::*;

fn packet(cpu: usize, table: u64) -> Packet {
    let mut regs = Registers::default();
    regs.x[0] = 3;
    regs.tls = 5;
    Packet {
        ticket: Ticket {
            cpu,
            task: 6,
            principal: 17,
            slot: 2,
            generation: 123,
            epoch: 54,
        },
        table,
        regs,
        slice: Slice::default(),
    }
}

fn refused(cpu: usize, p: Packet, state: &mut Simulated) {
    let slot = Slot::new();
    assert!(slot.post(p));
    let work = slot.begin().unwrap();
    assert!(!serve_packet(cpu, IDLE_ROOT, &mut Engine(state), work));
    // No reply, no reuse. Hardware failures are terminal in the real loop.
    assert!(!slot.empty() && !slot.returned());
    assert!(slot.collect().is_none());
    assert!(!slot.post(packet(1, 1)));
    assert!(!state.events.contains(&Event::Publish));
}

#[test]
fn misdirected_or_idle_work_never_installs_a_table() {
    for (worker, ticket, table, active) in [
        (0, 0, 2, IDLE_ROOT),
        (CPUS, CPUS, 2, IDLE_ROOT),
        (1, 3, 2, IDLE_ROOT),
        (2, 2, IDLE_ROOT, IDLE_ROOT),
        (3, 3, 2, 77),
    ] {
        let mut state = Simulated::new();
        state.active = active;
        refused(worker, packet(ticket, table), &mut state);
        assert!(state.events.is_empty());
        assert_eq!(state.active, active);
        assert_eq!(state.reads, 0);
    }
}

#[test]
fn failed_user_switch_keeps_the_exchange_held_without_entry() {
    let mut state = Simulated::new();
    state.block_switch_to = Some(42);
    refused(2, packet(2, 42), &mut state);
    assert_eq!(state.events, [Event::Switch(42)]);
    assert_eq!(state.active, IDLE_ROOT);
    assert_eq!(state.reads, 0);
}

#[test]
fn failed_withdrawal_never_returns_the_saved_frame() {
    let mut state = Simulated::new();
    state.block_switch_to = Some(IDLE_ROOT);
    state.irq = true;
    refused(3, packet(3, 7), &mut state);
    assert_eq!(
        state.events,
        [
            Event::Switch(7),
            Event::Arm,
            Event::Enter,
            Event::Ack,
            Event::Stop,
            Event::Switch(IDLE_ROOT)
        ]
    );
    assert_eq!(state.active, 7);
    assert_eq!(state.reads, 2);
}

#[test]
fn both_trap_kinds_return_the_exact_ticket_and_fresh_frame_after_idle() {
    let slot = Slot::new();
    for cpu in 1..CPUS {
        for irq in [false, true] {
            let mut state = Simulated::new();
            let mut updated = Registers::default();
            updated.x[0] = 101;
            updated.tls = 103;
            updated.simd[31] = u128::MAX;
            state.result = Some(updated);
            state.stamps = [11, 19, 27];
            state.irq = irq;
            let p = packet(cpu, 9);
            let ticket = p.ticket;
            assert!(slot.post(p));
            let work = slot.begin().unwrap();
            assert!(serve_packet(cpu, IDLE_ROOT, &mut Engine(&mut state), work));
            let mut events = vec![Event::Switch(9), Event::Arm, Event::Enter];
            if irq {
                events.push(Event::Ack);
            }
            events.extend([Event::Stop, Event::Switch(IDLE_ROOT), Event::Publish]);
            assert_eq!(state.events, events);
            assert_eq!(state.active, IDLE_ROOT);
            assert_eq!(state.reads, 3);
            assert!(slot.returned());
            let p = slot.collect().unwrap();
            assert!(slot.empty() && slot.collect().is_none());
            assert_eq!((p.ticket, p.table), (ticket, 9));
            assert_eq!(
                (p.regs.x[0], p.regs.tls, p.regs.simd[31]),
                (101, 103, u128::MAX)
            );
            assert_eq!(
                (p.slice.start, p.slice.end, p.slice.released, p.slice.irq),
                (11, 19, 27, irq)
            );
        }
    }
}
