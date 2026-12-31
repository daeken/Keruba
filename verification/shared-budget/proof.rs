//! Verify admission on the page sets represented by the caller's plan.
#![no_std]
#![allow(dead_code)]

use vstd::prelude::*;

#[macro_use]
#[path = "../../kernel/linux/src/shared_budget.rs"]
mod production;

macro_rules! checked_budget {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
    };
}

shared_budget_source!(checked_budget);

verus! {

spec fn fits(
    capacity: usize, used: usize, missing: usize,
    limit: usize, writers_outside: usize, count: usize, writable: bool,
) -> bool {
    used as int + missing as int <= capacity as int
        && (writable ==> writers_outside as int + count as int <= limit as int)
}

// The identities are (inode generation, file page). A request and its
// selected inode's writeback set may overlap, even on a full cache.
type Page = (nat, nat);

proof fn union_count(a: Set<Page>, b: Set<Page>)
    ensures a.union(b).len() == a.len() + b.difference(a).len(),
    decreases b.len(),
{
    if b.len() == 0 {
        assert(b =~= Set::<Page>::empty());
        assert(a.union(b) =~= a);
        assert(b.difference(a) =~= Set::<Page>::empty());
    } else {
        let p = b.choose();
        let rest = b.remove(p);
        union_count(a, rest);
        assert(a.union(b) =~= a.union(rest).insert(p));
        if a.contains(p) {
            assert(b.difference(a) =~= rest.difference(a));
        } else {
            assert(b.difference(a) =~= rest.difference(a).insert(p));
        }
    }
}

proof fn exact_admission(
    resident: Set<Page>, writers: Set<Page>, request: Set<Page>,
    capacity: usize, used: usize, missing: usize,
    limit: usize, outside: usize, count: usize, writable: bool,
)
    requires
        writers.len() <= limit as int,
        used as int == resident.len(),
        missing as int == request.difference(resident).len(),
        outside as int == writers.difference(request).len(),
        count as int == request.len(),
    ensures
        fits(capacity, used, missing, limit, outside, count, writable)
            <==> (resident.union(request).len() <= capacity as int
                && (if writable { writers.union(request) } else { writers }).len() <= limit as int),
{
    union_count(resident, request);
    union_count(request, writers);
    assert(request.union(writers) =~= writers.union(request));
}


// A reservation may outlive its last writable alias. A read-only
// descriptor never adds one. Repeated reservations are idempotent.
spec fn selected(writers: Set<Page>, inode: nat) -> Set<Page> {
    writers.filter(|page: Page| page.0 == inode)
}

spec fn bounded(writers: Set<Page>, limit: usize) -> bool {
    forall|inode: nat| #[trigger] selected(writers, inode).len() <= limit as int
}

spec fn reserve(writers: Set<Page>, request: Set<Page>, writable: bool) -> Set<Page> {
    if writable { writers.union(request) } else { writers }
}

proof fn reservation_projection(
    writers: Set<Page>, request: Set<Page>, inode: nat, writable: bool, key: nat,
)
    requires forall|p: Page| request.contains(p) ==> p.0 == inode,
    ensures
        selected(reserve(writers, request, writable), key) ==
            if key == inode { reserve(selected(writers, key), request, writable) }
            else { selected(writers, key) },
{
    if key == inode {
        assert(selected(reserve(writers, request, writable), key)
            =~= reserve(selected(writers, key), request, writable));
    } else {
        assert(selected(reserve(writers, request, writable), key) =~= selected(writers, key));
    }
}

proof fn all_files(
    resident: Set<Page>, writers: Set<Page>, request: Set<Page>, inode: nat,
    capacity: usize, used: usize, missing: usize,
    limit: usize, outside: usize, count: usize, writable: bool,
)
    requires
        writers.subset_of(resident),
        bounded(writers, limit),
        forall|p: Page| request.contains(p) ==> p.0 == inode,
        used as int == resident.len(),
        missing as int == request.difference(resident).len(),
        outside as int == selected(writers, inode).difference(request).len(),
        count as int == request.len(),
    ensures
        fits(capacity, used, missing, limit, outside, count, writable)
            <==> (resident.union(request).len() <= capacity as int
                && bounded(reserve(writers, request, writable), limit)),
        reserve(writers, request, writable).subset_of(resident.union(request)),
        reserve(reserve(writers, request, writable), request, writable)
            == reserve(writers, request, writable),
{
    let next = reserve(writers, request, writable);
    let own = selected(writers, inode);
    assert(own.len() <= limit as int);
    exact_admission(resident, own, request, capacity, used, missing, limit, outside, count, writable);
    reservation_projection(writers, request, inode, writable, inode);
    if fits(capacity, used, missing, limit, outside, count, writable) {
        assert forall|key: nat| #[trigger] selected(next, key).len() <= limit as int by {
            reservation_projection(writers, request, inode, writable, key);
        }
    }
    assert(reserve(next, request, writable) =~= next);
}

}
