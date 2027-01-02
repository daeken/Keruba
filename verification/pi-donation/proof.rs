//! Executable propagation over a projection of validated donor-to-owner slots.
#![no_std]
#![allow(dead_code)]
use vstd::prelude::*;

#[macro_use]
#[path = "../../kernel/linux/src/futex/pi/donation.rs"]
mod production;

macro_rules! verified_function {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($out: $ret) $($contract)* $body }
    };
}
macro_rules! verified_scan {
    (while ($condition:expr) [$($invariants:tt)*] $body:block) => {
        ::vstd::prelude::verus_exec_expr! { while $condition $($invariants)* $body }
    };
}
macro_rules! verified_facts {
    (snapshot $name:ident, $array:ident) => {
        let $name = ::vstd::prelude::verus_exec_expr!(Ghost::<Seq<i8>>($array@));
    };
    ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
}
donation_source!(verified_function, verified_scan, verified_facts);

verus! {

#[cfg(not(any(server_root, xavier_root)))]
const TASKS: usize = 16;
#[cfg(all(server_root, not(xavier_root)))]
const TASKS: usize = 32;
#[cfg(xavier_root)]
const TASKS: usize = 64;

type Edges = Seq<Option<usize>>;

spec fn edge(edges: Edges, x: int, y: int) -> bool {
    0 <= x < edges.len() && 0 <= y < edges.len() && edges[x] == Some(y as usize)
}

spec fn walk(edges: Edges, path: Seq<int>) -> bool {
    &&& path.len() > 0
    &&& forall|k: int| 0 <= k < path.len() ==> 0 <= #[trigger] path[k] < edges.len()
    &&& forall|k: int| 0 <= k < path.len() - 1 ==> edge(edges, #[trigger] path[k], path[k + 1])
}

spec fn witness(base: Seq<i8>, edges: Edges, value: i8, dest: int, path: Seq<int>) -> bool {
    walk(edges, path) && path.last() == dest && base[path.first()] == value
}

spec fn sourced(base: Seq<i8>, edges: Edges, value: i8, dest: int) -> bool {
    exists|path: Seq<int>| #[trigger] witness(base, edges, value, dest, path)
}

#[verifier::opaque]
spec fn explained(base: Seq<i8>, edges: Edges, values: Seq<i8>) -> bool {
    forall|i: int| 0 <= i < values.len() ==> sourced(base, edges, #[trigger] values[i], i)
}

spec fn below(base: Seq<i8>, values: Seq<i8>) -> bool {
    forall|i: int| 0 <= i < values.len() ==> #[trigger] values[i] <= base[i]
}

spec fn stable(edges: Edges, values: Seq<i8>, n: int) -> bool {
    forall|i: int, j: int| 0 <= i < n && #[trigger] edge(edges, i, j) ==> values[j] <= values[i]
}

#[verifier::opaque]
spec fn potential(values: Seq<i8>) -> int
    decreases values.len(),
{
    if values.len() == 0 {
        0
    } else {
        potential(values.drop_last()) + (values.last() as int + 128)
    }
}

proof fn nonnegative(values: Seq<i8>)
    ensures potential(values) >= 0,
    decreases values.len(),
{
    reveal(potential);
    if values.len() > 0 {
        nonnegative(values.drop_last());
    }
}

proof fn replace_cost(values: Seq<i8>, j: int, x: i8)
    requires 0 <= j < values.len(),
    ensures potential(values.update(j, x)) == potential(values) + x - values[j],
    decreases values.len(),
{
    reveal(potential);
    if j == values.len() - 1 {
        assert(values.update(j, x).drop_last() =~= values.drop_last());
    } else {
        assert(values.update(j, x).drop_last() =~= values.drop_last().update(j, x));
        replace_cost(values.drop_last(), j, x);
    }
}

proof fn initial(base: Seq<i8>, edges: Edges)
    requires base.len() == edges.len(),
    ensures explained(base, edges, base),
{
    reveal(explained);
    assert forall|i: int| 0 <= i < base.len() implies sourced(base, edges, #[trigger] base[i], i) by {
        let path = seq![i];
        assert(witness(base, edges, base[i], i, path));
    }
}

proof fn relaxation(base: Seq<i8>, edges: Edges, values: Seq<i8>, i: int, j: int)
    requires
        base.len() == values.len() == edges.len() == TASKS, edge(edges, i, j),
        below(base, values), explained(base, edges, values), values[i] < values[j],
    ensures
        below(base, values.update(j, values[i])),
        explained(base, edges, values.update(j, values[i])),
        potential(values.update(j, values[i])) < potential(values),
{
    reveal(explained);
    replace_cost(values, j, values[i]);
    let old = choose|path: Seq<int>| witness(base, edges, values[i], i, path);
    let appended = old.push(j);
    assert forall|k: int| 0 <= k < appended.len() - 1 implies edge(edges, #[trigger] appended[k], appended[k + 1]) by {
        if k < old.len() - 1 {
            assert(edge(edges, old[k], old[k + 1]));
        } else {
            assert(old[k] == old.last());
        }
    }
    assert(witness(base, edges, values[i], j, appended));
    let next = values.update(j, values[i]);
    assert forall|k: int| 0 <= k < next.len() implies sourced(base, edges, #[trigger] next[k], k) by {
        if k != j {
            assert(sourced(base, edges, values[k], k));
        }
    }
}

// At a fixed point each reachable donor bounds the destination. Together
// with its explicit witness this characterizes the minimum exactly.
proof fn donor_bound(base: Seq<i8>, edges: Edges, values: Seq<i8>, path: Seq<int>)
    requires base.len() == values.len() == edges.len() == TASKS,
        below(base, values), stable(edges, values, TASKS as int), walk(edges, path),
    ensures values[path.last()] <= base[path.first()],
    decreases path.len(),
{
    if path.len() > 1 {
        let prefix = path.drop_last();
        assert(walk(edges, prefix));
        assert(edge(edges, path[path.len() - 2], path.last()));
        donor_bound(base, edges, values, prefix);
    }
}

// Combine the donor bound with the existence of an attaining donor.
spec fn minimum_on_paths(base: Seq<i8>, edges: Edges, values: Seq<i8>) -> bool {
    &&& explained(base, edges, values)
    &&& forall|path: Seq<int>| #[trigger] walk(edges, path) ==> values[path.last()] <= base[path.first()]
}

proof fn all_donors(base: Seq<i8>, edges: Edges, values: Seq<i8>)
    requires base.len() == values.len() == edges.len() == TASKS,
        explained(base, edges, values), below(base, values), stable(edges, values, TASKS as int),
    ensures minimum_on_paths(base, edges, values),
{
    assert forall|path: Seq<int>| #[trigger] walk(edges, path) implies values[path.last()] <= base[path.first()] by {
        donor_bound(base, edges, values, path);
    }
}

}
