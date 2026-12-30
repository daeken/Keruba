//! Exclusive processor, process and memory ownership for each active run.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/handoff.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }

    macro_rules! checked_methods {
        (impl $ty:ident {
            $($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block)*
        }) => {
            verus! {
                impl $ty {
                    $(fn $name($($args)*) -> ($result : $ret)
                        $($contracts)*
                        $body)*
                }
            }
        };
    }

    macro_rules! checked_scan {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] { $($start:tt)* }
            while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($end:tt)* }) => {
            verus! {
                impl Outstanding {
                    fn $name($($args)*) -> ($result : $ret)
                        $($contracts)*
                    {
                        $($start)*
                        while $($condition)* $($invariants)* $body
                        $($end)*
                    }
                }
            }
        };
    }

    handoff_source!(checked_data, checked_methods, checked_scan);

    verus! {

    spec fn disjoint(t: Ticket, u: Ticket) -> bool {
        t.cpu != u.cpu && t.task != u.task && t.principal != u.principal && t.slot != u.slot
    }

    spec fn valid(s: &Outstanding) -> bool {
        &&& forall |i: int| 0 <= i < CPUS ==> match #[trigger] s.active@[i] {
            None => true,
            Some(t) => t.cpu == i && i > 0 && t.principal > 0 && t.generation > 0
                && 0 < t.epoch <= s.epoch,
        }
        &&& forall |i: int, j: int| 0 <= i < CPUS && 0 <= j < CPUS && i != j ==>
            match (#[trigger] s.active@[i], #[trigger] s.active@[j]) {
                (Some(t), Some(u)) => disjoint(t, u) && t.epoch != u.epoch,
                _ => true,
            }
    }

    spec fn clear_prefix(s: &Outstanding, slot: usize, end: int) -> bool {
        forall |i: int| 0 <= i < end ==> match #[trigger] s.active@[i] {
            Some(t) => t.slot != slot,
            None => true,
        }
    }

    spec fn unreserved(s: &Outstanding, slot: usize) -> bool {
        clear_prefix(s, slot, CPUS as int)
    }

    spec fn compatible(s: &Outstanding, request: Ticket, end: int) -> bool {
        forall |i: int| 0 <= i < end ==> match #[trigger] s.active@[i] {
            Some(t) => disjoint(t, request),
            None => true,
        }
    }

    spec fn admissible(s: &Outstanding, request: Ticket, count: usize) -> bool {
        &&& 0 < request.cpu < count <= CPUS
        &&& request.principal > 0 && request.generation > 0
        &&& s.epoch < u64::MAX
        &&& compatible(s, request, CPUS as int)
    }

    spec fn stamped(request: Ticket, epoch: u64) -> Ticket {
        Ticket { epoch, ..request }
    }

    spec fn exact(s: &Outstanding, source: usize, receipt: Ticket) -> bool {
        0 < source < CPUS && s.active@[source as int] == Some(receipt)
    }

    /// Execute two complete reservations of the same CPU and space.
    /// The first receipt stays unusable while the second is outstanding.
    fn round_trip(s: &mut Outstanding, t: Ticket, count: usize) -> (ok: bool)
        requires valid(old(s)), admissible(old(s), t, count),
            old(s).epoch as int + 2 <= u64::MAX,
        ensures
            ok,
            final(s).active@ == old(s).active@,
            final(s).epoch as int == old(s).epoch as int + 2,
    {
        assert(old(s).active@[t.cpu as int] == None::<Ticket>);
        let Some(first) = s.issue(t, count) else { return false; };
        if s.idle(t.slot) || s.available(t) || !s.accept(t.cpu, first) {
            return false;
        }
        assert(s.active@ =~= old(s).active@);
        let Some(second) = s.issue(t, count) else { return false; };
        if s.accept(t.cpu, first) || s.idle(t.slot) || !s.accept(t.cpu, second) {
            return false;
        }
        assert(s.active@ =~= old(s).active@);
        s.idle(t.slot)
    }

    // Every linked transition preserves a live reservation, removes only
    // the named one, or populates an empty CPU with a fresh dispatch.
    spec fn step(before: &Outstanding, after: &Outstanding, removed: Option<Ticket>) -> bool {
        &&& before.epoch <= after.epoch
        &&& forall |i: int| 0 <= i < CPUS ==>
            match (#[trigger] before.active@[i], #[trigger] after.active@[i]) {
                (Some(t), Some(u)) => t == u,
                (Some(t), None) => removed == Some(t),
                (None, Some(u)) => u.epoch > before.epoch,
                (None, None) => true,
            }
    }

    proof fn only_owner_can_finish(s: &Outstanding, source: usize, t: Ticket)
        requires valid(s), exact(s, source, t),
        ensures
            source == t.cpu, t.epoch <= s.epoch,
            !unreserved(s, t.slot),
    {
    }

    proof fn local_and_remote_exclusion(s: &Outstanding, active: Ticket, request: Ticket)
        requires
            valid(s), exact(s, active.cpu, active),
            compatible(s, request, CPUS as int),
        ensures
            request.task != active.task,
            request.principal != active.principal,
            request.slot != active.slot,
            request.cpu != active.cpu,
    {
    }

    // Inductive step for any number of intervening issues, refusals, or
    // unrelated returns. An edit or withdrawal requires unreserved.
    proof fn held_until_return(s: &Outstanding, next: &Outstanding, t: Ticket,
                               removed: Option<Ticket>)
        requires
            valid(s), valid(next), exact(s, t.cpu, t),
            step(s, next, removed), removed != Some(t),
        ensures
            exact(next, t.cpu, t),
            !unreserved(next, t.slot),
    {
        assert(exact(next, t.cpu, t));
        only_owner_can_finish(next, t.cpu, t);
    }

    // A consumed or otherwise non-live receipt at or below the high-water
    // mark stays non-live across every later step, including slot reuse.
    proof fn stale_stays_stale(s: &Outstanding, next: &Outstanding, t: Ticket,
                               removed: Option<Ticket>, source: usize)
        requires
            valid(s), valid(next), step(s, next, removed),
            t.epoch <= s.epoch, !exact(s, t.cpu, t),
        ensures
            t.epoch <= next.epoch,
            !exact(next, t.cpu, t),
            !exact(next, source, t),
    {
        if exact(next, source, t) {
            only_owner_can_finish(next, source, t);
        }
    }

    }
}
