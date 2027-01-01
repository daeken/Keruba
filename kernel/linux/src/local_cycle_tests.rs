//! With a real reply waiting, even one wrong root observation must keep
//! the shared slot inaccessible. The host worker finishes before CPU 0.
use super::{tests::partners, *};
use crate::memory::{Mmu, platform, with_timed_pair};

type Readback = (Option<usize>, u64);

enum Request {
    WrongEpoch,
    IdleTable,
    Pair,
}
enum Outcome {
    Refused,
    HeldAfterTrap,
    Accepted,
}

fn attempt(request: Request, reads: &[Readback], outcome: Outcome) {
    let entered = !matches!(outcome, Outcome::Refused);
    let success = matches!(outcome, Outcome::Accepted);
    let (worker, local, sharing) = partners();
    let mut runs = Outstanding::new();
    let (remote, here) = runs.issue_pair(worker, local, 2, 10, sharing, 7).unwrap();
    let mut mmu = Mmu::default();
    let table = mmu.user_table(here.slot);
    let idle = mmu.idle_table();
    mmu.switch(Some(here.slot));
    mmu.pair_reads.borrow_mut().extend(reads);
    let mut frame = super::tests::sample_frame(1, 13);
    let mut tick = crate::Tick { stops: 0 };
    platform::post(remote, table, Registers::default());
    platform::await_trap(remote.cpu);
    assert_eq!(runs.accept(remote.cpu, remote), None);

    let ticket = Ticket {
        epoch: here.epoch + u64::from(matches!(request, Request::WrongEpoch)),
        ..here
    };
    let slice = runs.run_local(
        ticket,
        table,
        if matches!(request, Request::IdleTable) {
            table
        } else {
            idle
        },
        &mut frame,
        &mut LocalEngine {
            mmu: &mut mmu,
            tick: &mut tick,
        },
    );
    assert_eq!(slice.is_some(), success);
    assert_eq!(tick.stops, usize::from(entered));
    assert_eq!(frame.tls, 13);
    assert_eq!(runs.holds_local(here), !success);
    assert!(mmu.pair_reads.borrow().is_empty());
    assert!(!runs.may_access(here.slot));
    let (reply, ..) = platform::complete(remote.cpu).unwrap();
    assert_eq!(reply, remote);
    assert_eq!(runs.accept(remote.cpu, reply), success.then_some(7));
    assert_eq!(runs.may_access(here.slot), success);
    if let Some(slice) = slice {
        assert!(!slice.irq && slice.start < slice.end && slice.end < slice.released);
        assert_eq!(mmu.observed_root(), (None, idle));
        assert!(!runs.withdraw_local(here));
    }
}

#[test]
fn stale_or_misdirected_local_entry_cannot_run() {
    attempt(Request::WrongEpoch, &[], Outcome::Refused);
    attempt(Request::IdleTable, &[], Outcome::Refused);
    for read in [(Some(4), 5), (Some(5), 4), (None, 4)] {
        attempt(Request::Pair, &[read], Outcome::Refused);
    }
}

#[test]
fn wrong_table_at_trap_or_after_withdrawal_keeps_both_reservations() {
    let user = (Some(4), 4);
    for bad in [(Some(4), 3), (Some(7), 4), (None, 4)] {
        attempt(Request::Pair, &[user, bad], Outcome::HeldAfterTrap);
    }
    for bad in [
        (None, 4),
        (Some(4), u64::MAX),
        (Some(1), u64::MAX),
        (None, 17),
    ] {
        attempt(Request::Pair, &[user, user, bad], Outcome::HeldAfterTrap);
    }
}

#[test]
fn observed_idle_releases_exactly_one_local_slot_before_worker_acceptance() {
    with_timed_pair(|| attempt(Request::Pair, &[], Outcome::Accepted));
}

#[test]
fn wrong_idle_readback_stops_run_pair_with_worker_reply_unread() {
    use crate::memory::{Pair, test_bank};
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let mut bank = test_bank();
    bank.start_workers(2);
    let space = bank.space().unwrap();
    let (a, b, _) = partners();
    let mut local = bank
        .thread(&space, super::tests::sample_frame(1, 17))
        .unwrap();
    let worker = bank.bind(space, super::tests::sample_frame(2, 18));
    let pair = Pair {
        worker: worker.choice(a.owner),
        local: local.choice(b.owner),
    };
    let slot = pair.local.root;
    let user = bank.mmu.user_table(slot);
    let attached = (Some(slot), user);
    bank.mmu
        .pair_reads
        .borrow_mut()
        .extend([attached, attached, (None, user)]);
    let mut tick = crate::Tick { stops: 0 };

    let refusal = catch_unwind(AssertUnwindSafe(|| {
        let _ = bank.run_pair(pair, worker, &mut local, 2, &mut tick);
    }))
    .unwrap_err();
    let message = refusal
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| refusal.downcast_ref::<&str>().copied());
    assert_eq!(message, Some("invalid paired handoff"));
    assert_eq!(tick.stops, 1);
    assert!(bank.mmu.pair_reads.borrow().is_empty());
    assert!(bank.busy(1));
    assert!(!bank.runs.may_access(slot));
    let here = bank.runs.local.unwrap();
    assert_eq!(here.slot, slot);
    assert_eq!(here.task, b.owner.task);
    assert_eq!(bank.runs.held_for_test(1).1.regs.tls, 18);
    bank.await_trap(1, a.owner.task);

    // Test-only cleanup after unwinding. The actual image stops. The
    // injected observation has been consumed and the fake MMU is idle.
    assert_eq!(bank.mmu.observed_root(), (None, bank.mmu.idle_table()));
    assert!(bank.runs.withdraw_local(here));
    assert!(!bank.runs.may_access(slot));
    let (owner, returned, _) = bank.collect(1).unwrap();
    assert_eq!(owner, a.owner);
    bank.check_release(&local, &returned.space);
    bank.destroy(returned.space);
    bank.assert_drained();
    bank.park();
}

#[test]
fn run_pair_preserves_both_frames_and_both_timing_records() {
    use crate::memory::{Pair, test_bank};
    with_timed_pair(|| {
        let mut bank = test_bank();
        bank.start_workers(2);
        let space = bank.space().unwrap();
        let (a, b, _) = partners();
        let mut local = bank
            .thread(&space, super::tests::sample_frame(11, 17))
            .unwrap();
        let worker = bank.bind(space, super::tests::sample_frame(22, 18));
        let pair = Pair {
            worker: worker.choice(a.owner),
            local: local.choice(b.owner),
        };
        let mut tick = crate::Tick { stops: 0 };
        let reply = bank.run_pair(pair, worker, &mut local, 2, &mut tick);
        assert_eq!(reply.context.choice(a.owner), pair.worker);
        assert_eq!(local.choice(b.owner), pair.local);
        assert_eq!((reply.context.regs.pc, reply.context.regs.tls), (22, 18));
        assert_eq!((local.regs.pc, local.regs.tls), (11, 17));
        let stamps = |s: Slice| {
            (
                s.start - reply.sent,
                s.end - reply.sent,
                s.released - reply.sent,
                s.irq,
            )
        };
        assert_eq!(stamps(reply.worker), (20, 170, 180, false));
        assert_eq!(stamps(reply.local), (100, 200, 300, false));
        assert_eq!(tick.stops, 1);
        assert!(bank.runs.may_access(pair.worker.root));
        assert!(!bank.busy(1));
        assert_eq!(bank.mmu.observed_root(), (None, bank.mmu.idle_table()));
        bank.park();
    });
}
