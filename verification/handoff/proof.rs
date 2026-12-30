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
        (impl<$param:ident> $ty:ident<$arg:ident> {
            $($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block)*
        }) => {
            verus! {
                impl<$param> $ty<$arg> {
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
                impl<C> Outstanding<C> {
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

    spec fn valid<C>(s: &Outstanding<C>) -> bool {
        &&& forall |i: int| 0 <= i < CPUS ==> match #[trigger] s.active@[i] {
            None => true,
            Some(run) => {
                let t = run.ticket;
                t.cpu == i && i > 0 && t.principal > 0 && t.generation > 0
                    && 0 < t.epoch <= s.epoch
            },
        }
        &&& forall |i: int, j: int| 0 <= i < CPUS && 0 <= j < CPUS && i != j ==>
            match (#[trigger] s.active@[i], #[trigger] s.active@[j]) {
                (Some(a), Some(b)) => disjoint(a.ticket, b.ticket) && a.ticket.epoch != b.ticket.epoch,
                _ => true,
            }
    }

    spec fn clear_prefix<C>(s: &Outstanding<C>, slot: usize, end: int) -> bool {
        forall |i: int| 0 <= i < end ==> match #[trigger] s.active@[i] {
            Some(a) => a.ticket.slot != slot,
            None => true,
        }
    }

    spec fn unreserved<C>(s: &Outstanding<C>, slot: usize) -> bool {
        clear_prefix(s, slot, CPUS as int)
    }

    spec fn compatible<C>(s: &Outstanding<C>, request: Ticket, end: int) -> bool {
        forall |i: int| 0 <= i < end ==> match #[trigger] s.active@[i] {
            Some(a) => disjoint(a.ticket, request),
            None => true,
        }
    }

    spec fn admissible<C>(s: &Outstanding<C>, request: Ticket, count: usize) -> bool {
        &&& 0 < request.cpu < count <= CPUS
        &&& request.principal > 0 && request.generation > 0
        &&& s.epoch < u64::MAX
        &&& compatible(s, request, CPUS as int)
    }

    spec fn stamped(request: Ticket, epoch: u64) -> Ticket {
        Ticket { epoch, ..request }
    }

    spec fn exact<C>(s: &Outstanding<C>, source: usize, receipt: Ticket) -> bool {
        0 < source < CPUS && match s.active@[source as int] {
            Some(run) => run.ticket == receipt,
            None => false,
        }
    }

    /// Execute two complete reservations of the same CPU and space.
    /// The first receipt stays unusable while the second is outstanding.
    fn round_trip<C>(s: &mut Outstanding<C>, t: Ticket, count: usize, x: C, y: C)
        -> (out: Option<(C, C)>)
        requires valid(old(s)), admissible(old(s), t, count),
            old(s).epoch as int + 2 <= u64::MAX,
        ensures
            out == Some((x, y)),
            final(s).active@ == old(s).active@,
            final(s).epoch as int == old(s).epoch as int + 2,
    {
        assert(old(s).active@[t.cpu as int].is_none());
        let Ok(first) = s.issue(t, count, 10, x) else { return None; };
        if s.idle(t.slot) || s.available(t) { return None; }
        let a = s.accept(t.cpu, first)?;
        assert(s.active@ =~= old(s).active@);
        let Ok(second) = s.issue(t, count, 11, y) else { return None; };
        if s.accept(t.cpu, first).is_some() || s.idle(t.slot) {
            return None;
        }
        let b = s.accept(t.cpu, second)?;
        assert(s.active@ =~= old(s).active@);
        if !s.idle(t.slot) { return None; }
        Some((a, b))
    }

    // Every linked transition preserves a live reservation, removes only
    // the named one, or populates an empty CPU with a fresh dispatch.
    spec fn step<C>(before: &Outstanding<C>, after: &Outstanding<C>, removed: Option<Ticket>) -> bool {
        &&& before.epoch <= after.epoch
        &&& forall |i: int| 0 <= i < CPUS ==>
            match (#[trigger] before.active@[i], #[trigger] after.active@[i]) {
                (Some(t), Some(u)) => t == u,
                (Some(t), None) => removed == Some(t.ticket),
                (None, Some(u)) => u.ticket.epoch > before.epoch,
                (None, None) => true,
            }
    }

    proof fn only_owner_can_finish<C>(s: &Outstanding<C>, source: usize, t: Ticket)
        requires valid(s), exact(s, source, t),
        ensures
            source == t.cpu, t.epoch <= s.epoch,
            !unreserved(s, t.slot),
    {
    }

    proof fn local_and_remote_exclusion<C>(s: &Outstanding<C>, active: Ticket, request: Ticket)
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
    proof fn held_until_return<C>(s: &Outstanding<C>, next: &Outstanding<C>, t: Ticket,
                               removed: Option<Ticket>)
        requires
            valid(s), valid(next), exact(s, t.cpu, t),
            step(s, next, removed), removed != Some(t),
        ensures
            exact(next, t.cpu, t),
            next.active@[t.cpu as int] == s.active@[t.cpu as int],
            !unreserved(next, t.slot),
    {
        assert(exact(next, t.cpu, t));
        only_owner_can_finish(next, t.cpu, t);
    }

    // A consumed or otherwise non-live receipt at or below the high-water
    // mark stays non-live across every later step, including slot reuse.
    proof fn stale_stays_stale<C>(s: &Outstanding<C>, next: &Outstanding<C>, t: Ticket,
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
