//! Exclusive processor, process and memory ownership for each active run.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/local_cycle.rs"]
mod local_cycle;

#[macro_use]
#[path = "../../kernel/linux/src/pair_bridge.rs"]
mod pair_bridge;

#[macro_use]
#[path = "../../kernel/linux/src/handoff.rs"]
mod production;

#[macro_use]
#[path = "../../kernel/linux/src/recipient.rs"]
mod recipient;

#[path = "../../kernel/linux/src/cpu_capacity.rs"]
mod cpu_capacity;

use recipient::{Choice, Recipient};
use checked::{Context, Registers};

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

    macro_rules! facts {
        ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
    }

    macro_rules! checked_recipient {
        (impl $ty:ident {
            $($vis:vis fn $name:ident<$t:ident, $s:ident> ($($args:tt)*) -> ($out:ident : $ret:ty)
                [$($contracts:tt)*] $body:block)*
        }) => {
            verus! {
                impl $ty {
                    $(fn $name<$t, $s>($($args)*) -> ($out: $ret) $($contracts)* $body)*
                }
            }
        };
    }

    macro_rules! checked_choice {
        (impl $ty:ident {
            $vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contracts:tt)*] $body:block
        }) => {
            verus! {
                impl $ty {
                    fn $name($($args)*) -> ($out: $ret) $($contracts)* $body
                }
            }
        };
    }

    macro_rules! checked_recovery {
        (impl Outstanding<($owner:ty, $state:ty)> {
            $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block
        }) => {
            verus! {
                impl Outstanding<($owner, $state)> {
                    fn $name($($args)*) -> ($result: $ret) $($contracts)* $body
                }
            }
        };
    }

    recipient_source!(checked_data, checked_recipient);
    choice_source!(checked_choice);
    super::cpu_capacity::cpu_capacity_source!(checked_data);
    handoff_source!(checked_data, checked_methods, checked_scan, facts);
    paired_source!(checked_methods, checked_scan);
    recovery_source!(checked_recovery);
    include!("local.rs");
    include!("bridge.rs");

    verus! {

    // Expose exactly the columns read during recovery. The frame and
    // the rest of the live address space are opaque, independent values.
    #[derive(Clone, Copy)]
    pub(crate) struct Registers {
        pub(crate) payload: u64,
    }

    #[derive(Clone, Copy)]
    pub(crate) struct SpaceKey {
        pub(crate) slot: usize,
        pub(crate) generation: u64,
    }

    pub(crate) struct Space {
        pub(crate) key: SpaceKey,
        pub(crate) payload: u64,
    }

    pub(crate) struct Context {
        pub(crate) principal: u64,
        pub(crate) binding: SpaceKey,
        pub(crate) space: Space,
        pub(crate) regs: Registers,
    }

    spec fn bound(pair: (Recipient, Context), t: Ticket) -> bool {
        &&& pair.0.cpu == t.cpu
        &&& pair.0.task == t.task
        &&& pair.1.principal == t.principal
        &&& pair.1.binding == SpaceKey { slot: t.slot, generation: t.generation }
        &&& pair.1.space.key == pair.1.binding
    }

    spec fn recoverable(s: &Outstanding<(Recipient, Context)>, source: usize, receipt: Ticket) -> bool {
        &&& s.local.is_none()
        &&& exact(s, source, receipt)
        &&& bound(s.active@[source as int].unwrap().context, receipt)
    }

    spec fn disjoint(t: Ticket, u: Ticket) -> bool {
        t.cpu != u.cpu && t.task != u.task && t.principal != u.principal && t.slot != u.slot
    }

    spec fn observed(x: Sharing) -> bool {
        x.owners >= 1 && x.aliases >= x.snapshots
    }

    spec fn serial(x: Sharing) -> bool {
        !(x.owners == 1 && x.snapshots == x.aliases)
    }

    spec fn empty<C>(s: &Outstanding<C>, end: int) -> bool {
        forall |i:int| 0 <= i < end ==> #[trigger] s.active@[i] == None::<Run<C>>
    }

    spec fn pairable<C>(s: &Outstanding<C>, worker: Choice, local: Choice, count: usize,
                        sharing: Sharing) -> bool {
        let a = worker.owner;
        let b = local.owner;
        &&& admissible(s, requested(worker, a.cpu), count)
        &&& observed(sharing) && sharing.owners > 1
        &&& empty(s, CPUS as int)
        &&& b.cpu == 0 && a.task != b.task && a.tid != b.tid
        &&& a.tid > 0 && b.tid > 0 && a.pid > 0 && a.generation > 0
        &&& a.leader == b.leader && a.pid == b.pid
        &&& a.vm == b.vm && a.generation == b.generation
        &&& local.principal > 0 && worker.principal != local.principal
        &&& worker.root == local.root && worker.root_generation == local.root_generation
    }

    spec fn companions(here: Ticket, remote: Ticket) -> bool {
        &&& here.cpu == 0 && remote.cpu != 0
        &&& here.task != remote.task && here.principal > 0 && here.principal != remote.principal
        &&& here.slot == remote.slot && here.generation == remote.generation
        &&& here.epoch == remote.epoch
    }

    spec fn valid<C>(s: &Outstanding<C>) -> bool {
        &&& match s.local {
            None => true,
            Some(here) => {
                &&& 0 < s.waiting < CPUS
                &&& match s.active@[s.waiting as int] {
                    None => false,
                    Some(run) => companions(here, run.ticket),
                }
                &&& forall |i:int| 0 <= i < CPUS && i != s.waiting ==>
                    #[trigger] s.active@[i] == None::<Run<C>>
            }
        }
        &&& s.waiting == 0 || (s.waiting < CPUS && match s.active@[s.waiting as int] {
            Some(last) => last.ticket.epoch == s.epoch,
            None => false,
        })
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

    // The scheduler tests individual bits. The high bound is also the
    // premise of the placement theorem in the selection suite.
    spec fn bit(mask: usize, i: usize) -> bool {
        mask & (1usize << i) != 0
    }

    spec fn free_prefix<C>(s: &Outstanding<C>, end: usize, mask: usize) -> bool {
        &&& mask < (1usize << CPUS)
        &&& mask & 1 == 1
        &&& forall |j: usize| 1 <= j < CPUS ==>
            (#[trigger] bit(mask, j)) == (j < end && s.active@[j as int].is_none())
    }

    proof fn initial_free<C>(s: &Outstanding<C>)
        ensures free_prefix(s, 1, 1),
    {
        let cpus = CPUS;
        assert(1usize < (1usize << cpus)) by (bit_vector) requires 1usize <= cpus <= 8usize;
        assert(1usize & 1usize == 1usize) by (bit_vector);
        assert forall |j: usize| 1 <= j < CPUS implies !#[trigger] bit(1, j) by {
            assert(1usize & (1usize << j) == 0) by (bit_vector)
                requires 1usize <= j;
        }
    }

    proof fn extend_free<C>(s: &Outstanding<C>, i: usize, mask: usize)
        requires 1 <= i < CPUS, free_prefix(s, i, mask),
        ensures free_prefix(s, (i + 1) as usize, if s.active@[i as int].is_none() {
            mask | (1usize << i)
        } else { mask }),
    {
        let added = mask | (1usize << i);
        let next = if s.active@[i as int].is_none() { added } else { mask };
        let cpus = CPUS;
        assert(added < (1usize << cpus) && added & 1usize == 1usize) by (bit_vector)
            requires 1usize <= i < cpus <= 8usize, mask < (1usize << cpus), mask & 1usize == 1usize,
                added == mask | (1usize << i);
        assert forall |j: usize| 1 <= j < CPUS implies
            (#[trigger] bit(next, j)) == (j < i + 1 && s.active@[j as int].is_none()) by {
            assert(bit(mask, j) == (j < i && s.active@[j as int].is_none()));
            assert(((mask | (1usize << i)) & (1usize << j) != 0)
                == (i == j || mask & (1usize << j) != 0)) by (bit_vector)
                requires i < 8usize, j < 8usize;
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
        &&& s.waiting == 0
        &&& 0 < request.cpu < count <= CPUS
        &&& request.principal > 0 && request.generation > 0
        &&& s.epoch < u64::MAX
        &&& compatible(s, request, CPUS as int)
    }

    // Provided the non-CPU prerequisites hold, the bit observed by
    // placement is exactly the CPU admission decision for this request.
    proof fn free_matches_issue<C>(s: &Outstanding<C>, request: Ticket, count: usize, mask: usize)
        requires
            valid(s), s.waiting == 0, 1 <= count <= CPUS, free_prefix(s, count, mask),
            1 <= request.cpu < CPUS,
            request.principal > 0, request.generation > 0, s.epoch < u64::MAX,
            forall |j: int| 0 <= j < CPUS ==> match #[trigger] s.active@[j] {
                Some(a) => a.ticket.task != request.task && a.ticket.slot != request.slot
                    && a.ticket.principal != request.principal,
                None => true,
            },
        ensures bit(mask, request.cpu) == admissible(s, request, count),
    {
        if bit(mask, request.cpu) {
            assert forall |j: int| 0 <= j < CPUS implies match #[trigger] s.active@[j] {
                Some(a) => disjoint(a.ticket, request),
                None => true,
            } by {
                if let Some(a) = s.active@[j] {
                    assert(j != request.cpu);
                    assert(a.ticket.cpu == j);
                }
            }
        } else if admissible(s, request, count) {
            assert(s.active@[request.cpu as int].is_none());
        }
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

    // The worker can trap first. Even its exact receipt cannot open
    // access. An arbitrary failed local withdrawal must not change this.
    // After CPU 0 returns, the same space and all aliases stay excluded
    // until the exact worker response is acquired.
    fn pair_cycle<C>(
        s: &mut Outstanding<C>, worker: Choice, local: Choice, count: usize, sharing: Sharing,
        sent: u64, context: C, attempt: Ticket, reply: Ticket, slot: usize,
    ) -> (out: Option<C>)
        requires valid(old(s)), pairable(old(s), worker, local, count, sharing),
        ensures
            out == Some(context), valid(final(s)), final(s).local.is_none(),
            final(s).active@ == old(s).active@, final(s).waiting == 0,
            final(s).epoch as int == old(s).epoch as int + 1,
    {
        let Ok((remote, here)) = s.issue_pair(worker, local, count, sent, sharing, context)
            else { return None; };
        if s.accept(remote.cpu, remote).is_some() || s.may_access(slot) || s.available(attempt) {
            return None;
        }
        if !s.withdraw_local(attempt) {
            if s.accept(remote.cpu, reply).is_some() || !s.withdraw_local(here) {
                return None;
            }
        }
        if s.withdraw_local(here) || s.may_access(slot) || s.available(attempt) {
            return None;
        }
        let c = match s.accept(remote.cpu, reply) {
            Some(c) => c,
            None => s.accept(remote.cpu, remote)?,
        };
        assert(s.active@ =~= old(s).active@);
        if s.accept(remote.cpu, remote).is_some() || !s.may_access(slot) { return None; }
        Some(c)
    }

    // Exercise the very same frame installation used by Memory::collect.
    // Early or duplicate replies cannot change the frame or free the slot.
    fn paired_recovery(
        s: &mut Outstanding<(Recipient, Context)>, worker: Choice, local: Choice,
        count: usize, sharing: Sharing, sent: u64, context: Context,
        early: Registers, fresh: Registers,
    ) -> (out: Option<(Recipient, Context)>)
        requires
            valid(old(s)), pairable(old(s), worker, local, count, sharing),
            bound((worker.owner, context), requested(worker, worker.owner.cpu)),
        ensures
            valid(final(s)), final(s).local.is_none(), final(s).waiting == 0,
            final(s).active@ == old(s).active@,
            final(s).epoch as int == old(s).epoch as int + 1,
            out == Some((worker.owner, Context { regs: fresh, ..context })),
    {
        let Ok((remote, here)) = s.issue_pair(
            worker, local, count, sent, sharing, (worker.owner, context),
        ) else { return None; };
        if s.recover(remote.cpu, remote, early).is_some() || !s.withdraw_local(here) {
            return None;
        }
        if s.may_access(remote.slot) { return None; }
        let returned = s.recover(remote.cpu, remote, fresh)?;
        assert(s.active@ =~= old(s).active@);
        if s.recover(remote.cpu, remote, early).is_some() || !s.may_access(remote.slot) {
            return None;
        }
        Some(returned)
    }

    // A retired CPU 0 acknowledgement cannot become current again.
    proof fn local_stays_stale<C>(s: &Outstanding<C>, next: &Outstanding<C>, here: Ticket,
                                  removed: Option<Ticket>)
        requires
            valid(s), valid(next), step(s, next, removed),
            here.epoch <= s.epoch, s.local != Some(here),
        ensures
            here.epoch <= next.epoch, next.local != Some(here),
    {
    }

    /// Execute two complete reservations of the same CPU and space.
    /// The first receipt stays unusable while the second is outstanding.
    fn round_trip<C>(s: &mut Outstanding<C>, t: Ticket, count: usize, sharing: Sharing, x: C, y: C)
        -> (out: Option<(C, C)>)
        requires valid(old(s)), observed(sharing), admissible(old(s), t, count),
            old(s).epoch as int + 2 <= u64::MAX,
        ensures
            out == Some((x, y)),
            final(s).active@ == old(s).active@, final(s).waiting == 0,
            final(s).epoch as int == old(s).epoch as int + 2,
    {
        assert(old(s).active@[t.cpu as int].is_none());
        let Ok(first) = s.issue(t, count, 10, sharing, x) else { return None; };
        if s.idle(t.slot) || s.available(t) { return None; }
        let a = s.accept(t.cpu, first)?;
        assert(s.active@ =~= old(s).active@);
        let Ok(second) = s.issue(t, count, 11, sharing, y) else { return None; };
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
    spec fn destination(winner: Choice, cpu: usize) -> Recipient {
        Recipient { cpu, ..winner.owner }
    }

    spec fn requested(winner: Choice, cpu: usize) -> Ticket {
        Ticket {
            cpu, task: winner.owner.task, principal: winner.principal,
            slot: winner.root, generation: winner.root_generation, epoch: 0,
        }
    }

    // The same projection used by selection is re-read after signal delivery.
    // CPU 0 alone can change the reservation table between preflight and issue.
    // B is the immutable execution identity, R the replaceable registers and S
    // the root. The hardware return supplies only new registers and the ticket.
    fn worker_cycle<B, R, S>(
        s: &mut Outstanding<(Recipient, ((B, R), S))>,
        count: usize, sent: u64, sharing: Sharing,
        winner: Choice, observed_now: Option<Choice>, cpu: usize,
        current: Option<Recipient>, registers: R,
        thread: &mut Option<(B, R)>, root: &mut Option<S>,
    ) -> (out: Option<Result<(), ((B, R), S)>>)
        requires valid(old(s)),
        ensures
            valid(final(s)), final(s).active@ == old(s).active@,
            out.is_some() == (
                observed_now == Some(winner) && observed(sharing)
                && admissible(old(s), requested(winner, cpu), count)
                && old(thread).is_some() && old(root).is_some()
            ),
            match out {
                None => {
                    &&& *final(s) == *old(s)
                    &&& *final(thread) == *old(thread) && *final(root) == *old(root)
                },
                Some(result) => {
                    &&& final(s).waiting == 0
                    &&& final(s).epoch as int == old(s).epoch as int + 1
                    &&& result.is_ok() == (current == Some(destination(winner, cpu)))
                    &&& match result {
                        Ok(()) => {
                            &&& *final(thread) == Some((old(thread).unwrap().0, registers))
                            &&& *final(root) == *old(root)
                        },
                        Err(pair) => {
                            &&& final(thread).is_none() && final(root).is_none()
                            &&& pair == ((old(thread).unwrap().0, registers), old(root).unwrap())
                        },
                    }
                },
            },
    {
        let placed = winner.admit(observed_now, cpu)?;
        let chosen = placed.owner;
        let ticket = Outstanding::<(Recipient, ((B, R), S))>::request(placed);
        assert(ticket == requested(winner, cpu));
        let epoch = s.issue_epoch(ticket, count, sharing)?;
        assert(old(s).active@[ticket.cpu as int].is_none());
        let (owner, context, space) = Recipient::take(Some(chosen), thread, root)?;
        let Ok(receipt) = s.issue(ticket, count, sent, sharing, (owner, (context, space)))
            else { return None; };
        assert(receipt == stamped(requested(winner, cpu), epoch));
        let wait = s.must_wait();
        assert(wait == serial(sharing));
        let (returned, ((identity, _), original)) = s.accept(ticket.cpu, receipt)?;
        assert(s.active@ =~= old(s).active@);
        assert(returned == chosen);
        Some(returned.restore(current, thread, root, ((identity, registers), original)))
    }

    spec fn step<C>(before: &Outstanding<C>, after: &Outstanding<C>, removed: Option<Ticket>) -> bool {
        &&& before.epoch <= after.epoch
        &&& before.local.is_some() ==> removed.is_none()
        &&& after.local.is_some() && before.epoch == after.epoch ==> before.local == after.local
        &&& match removed {
            Some(t) => exact(before, t.cpu, t),
            None => true,
        }
        &&& before.waiting != 0 ==> {
            &&& before.epoch == after.epoch
            &&& after.waiting == (match removed {
                Some(t) if t.cpu == before.waiting => 0usize,
                _ => before.waiting,
            })
        }
        &&& forall |i: int| 0 <= i < CPUS ==>
            match (#[trigger] before.active@[i], #[trigger] after.active@[i]) {
                (Some(t), Some(u)) => t == u,
                (Some(t), None) => removed == Some(t.ticket),
                (None, Some(u)) => u.ticket.epoch > before.epoch,
                (None, None) => true,
            }
    }

    // While a shared run is out, no local entry, new issue or mapping
    // access can pass. This holds after any number of unrelated receipts.
    fn blocked_until_return<C>(s: &Outstanding<C>, t: Ticket, request: Ticket, slot: usize)
        -> (denied: bool)
        requires valid(s), exact(s, t.cpu, t), s.waiting == t.cpu,
        ensures denied, forall |n: usize| !admissible(s, request, n),
    {
        s.must_wait() && !s.available(request) && !s.may_access(slot)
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
            s.waiting == t.cpu ==> next.waiting == t.cpu,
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

    spec fn returned<C>(s: &Outstanding<C>, replies: &[Option<Ticket>; CPUS], i: int) -> bool {
        s.local.is_none() && match s.active@[i] {
            Some(run) => replies@[i] == Some(run.ticket),
            None => false,
        }
    }

    // A pass can consume just the matching receipts in its visited prefix.
    // No assumption that a worker replied or that a reply was well formed.
    spec fn collected<C>(before: &Outstanding<C>, after: &Outstanding<C>,
                         replies: &[Option<Ticket>; CPUS], contexts: &[Option<C>; CPUS],
                         end: int) -> bool {
        &&& before.epoch == after.epoch && before.local == after.local
        &&& forall |i: int| #![trigger before.active@[i]] #![trigger after.active@[i]]
            #![trigger contexts@[i]]
            0 <= i < CPUS ==> {
            let taken = 0 < i < end && returned(before, replies, i);
            &&& after.active@[i] == if taken { None } else { before.active@[i] }
            &&& contexts@[i] == if taken {
                Some(before.active@[i].unwrap().context)
            } else { None }
        }
    }

    // Exercise the linked busy, acceptance and final task queries as a
    // finite client. A missing receipt models a still outstanding worker.
    // This says nothing about how long the dispatcher waits for a reply.
    fn drain_pass<C>(s: &mut Outstanding<C>, count: usize, replies: [Option<Ticket>; CPUS])
        -> (out: ([Option<C>; CPUS], bool))
        requires valid(old(s)), 1 <= count <= CPUS,
        ensures
            valid(final(s)),
            collected(old(s), final(s), &replies, &out.0, count as int),
            out.1 == (forall |i: int| 0 <= i < CPUS ==> match #[trigger] old(s).active@[i] {
                Some(run) => old(s).local.is_none() && 0 < i < count && replies@[i] == Some(run.ticket),
                None => true,
            }),
            out.1 == (forall |slot: usize| #[trigger] unreserved(final(s), slot)),
    {
        #[cfg(keruba_xavier)]
        let mut contexts: [Option<C>; CPUS] = [None, None, None, None, None, None, None, None];
        #[cfg(not(keruba_xavier))]
        let mut contexts: [Option<C>; CPUS] = [None, None, None, None];
        let mut cpu = 1usize;
        while cpu < count
            invariant
                1 <= cpu <= count <= CPUS, valid(s),
                collected(old(s), s, &replies, &contexts, cpu as int),
            decreases count - cpu,
        {
            if s.sent(cpu).is_some() {
                if let Some(t) = replies[cpu] {
                    contexts[cpu] = s.accept(cpu, t);
                }
            }
            cpu += 1;
        }
        // Like Memory::no_flights, check all slots, including offline ones.
        let mut i = 0usize;
        while i < CPUS
            invariant
                i <= CPUS, valid(s),
                collected(old(s), s, &replies, &contexts, count as int),
                forall |j: int| 0 <= j < i ==> #[trigger] s.active@[j] == None::<Run<C>>,
            decreases CPUS - i,
        {
            if s.task(i).is_some() {
                proof {
                    assert(old(s).active@[i as int].is_some());
                    let slot = s.active@[i as int].unwrap().ticket.slot;
                    assert(!unreserved(s, slot));
                }
                return (contexts, false);
            }
            i += 1;
        }
        (contexts, true)
    }

    }
}
