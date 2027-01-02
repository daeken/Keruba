//! Credit accounting on a projection of live scheduling fields.
//! The opaque payload stands for every other part of a task.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/priority/weights.rs"]
mod production;

use vstd::prelude::*;

macro_rules! data {
    ($($item:tt)*) => { verus! { $($item)* } };
}
macro_rules! step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
    };
}
macro_rules! scan {
    (while ($cond:expr) [$($invariants:tt)*] $body:block) => {
        ::vstd::prelude::verus_exec_expr! { while $cond $($invariants)* $body }
    };
}
macro_rules! facts {
    ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
}

weight_schema!(data);
weight_source!(step, scan, facts);
peer_debit_source!(step);

verus! {

#[cfg(not(any(server_root, xavier_root)))]
const TASKS: usize = 16;
#[cfg(all(server_root, not(xavier_root)))]
const TASKS: usize = 32;
#[cfg(xavier_root)]
const TASKS: usize = 64;

enum State {
    Free,
    Live,
    Stopped,
    Zombie(u32),
    Vfork,
}

struct Task {
    priority: Priority,
    state: State,
    context: Option<u64>,
    pending: Option<u64>,
    affinity: usize,
    payload: u64,
}

spec fn balance(t: Task, credit: i32) -> Task {
    Task { priority: Priority { credit, ..t.priority }, ..t }
}

spec fn runnable(t: Task, blocked: bool, free: usize) -> bool {
    &&& t.state == State::Live
    &&& t.context.is_some()
    &&& !blocked
    &&& (t.pending.is_some() || t.affinity & free != 0)
}

spec fn eligible(tasks: Seq<Task>, blocked: Seq<bool>, free: usize) -> Seq<bool> {
    Seq::new(TASKS as nat, |i: int| runnable(tasks[i], blocked[i], free))
}

spec fn clipped(x: int) -> i32 {
    if x < i32::MIN { i32::MIN }
    else if x > i32::MAX { i32::MAX }
    else { x as i32 }
}

spec fn share(p: Priority) -> int {
    20 - p.nice as int
}

spec fn earned(p: Priority, ready: bool) -> i32 {
    if ready { clipped(p.credit as int + share(p)) } else { p.credit }
}

spec fn sum_weights(tasks: Seq<Task>, ready: Seq<bool>, n: int) -> int
    decreases n,
{
    if n <= 0 {
        0
    } else {
        sum_weights(tasks, ready, n - 1)
            + if ready[n - 1] { share(tasks[n - 1].priority) } else { 0 }
    }
}

spec fn maximum(c: Seq<i32>, r: Seq<bool>, n: int, high: i32) -> bool {
    &&& forall |k: int| 0 <= k < n && r[k] ==> c[k] <= high
    &&& high == i32::MIN || exists |k: int| 0 <= k < n && r[k] && c[k] == high
}

spec fn best(c: Seq<i32>, r: Seq<bool>, k: int) -> bool {
    &&& r[k]
    &&& forall |j: int| 0 <= j < TASKS && r[j] ==> c[j] <= c[k]
}

spec fn proposed(tasks: Seq<Task>, ready: Seq<bool>, turn: WeightedTurn) -> bool {
    &&& turn.cost == sum_weights(tasks, ready, TASKS as int)
    &&& forall |i: int| 0 <= i < TASKS ==>
        (#[trigger] turn.credit@[i]) == earned(tasks[i].priority, ready[i])
    &&& forall |i: int| 0 <= i < TASKS ==>
        !(#[trigger] turn.blocked@[i]) == best(turn.credit@, ready, i)
}

proof fn classify(c: Seq<i32>, r: Seq<bool>, blocked: Seq<bool>, high: i32)
    requires
        c.len() == TASKS, r.len() == TASKS, blocked.len() == TASKS,
        maximum(c, r, TASKS as int, high),
        forall |k: int| 0 <= k < TASKS ==> (#[trigger] blocked[k]) == (!r[k] || c[k] != high),
    ensures forall |k: int| 0 <= k < TASKS ==> !(#[trigger] blocked[k]) == best(c, r, k),
{
    assert forall |k: int| 0 <= k < TASKS implies !(#[trigger] blocked[k]) == best(c, r, k) by {
        if best(c, r, k) && high != i32::MIN {
            let j = choose |j: int| 0 <= j < TASKS && r[j] && c[j] == high;
            assert(c[j] <= c[k]);
        }
    }
}

spec fn installed(before: Seq<Task>, after: Seq<Task>, c: Seq<i32>, n: int) -> bool {
    forall |i: int| 0 <= i < TASKS ==> (#[trigger] after[i]) ==
        if i < n { balance(before[i], c[i]) } else { before[i] }
}

spec fn settled(before: Seq<Task>, after: Seq<Task>, c: Seq<i32>, cost: i32, winner: usize) -> bool {
    forall |i: int| 0 <= i < TASKS ==> (#[trigger] after[i]) == balance(before[i],
        if i == winner { clipped(c[i] as int - cost as int) } else { c[i] })
}

// A proposed entry must have maximum earned credit. Saturation is
// applied separately to the addition and the winner's debit.
spec fn qualifies(tasks: Seq<Task>, r: Seq<bool>, i: int) -> bool {
    &&& 0 <= i < TASKS
    &&& r[i]
    &&& forall |j: int| 0 <= j < TASKS && r[j] ==>
        earned(tasks[j].priority, true) <= earned(tasks[i].priority, true)
}

spec fn effect(before: Seq<Task>, after: Seq<Task>, r: Seq<bool>, winner: usize) -> bool {
    forall |i: int| 0 <= i < TASKS ==> {
        let credit = earned(before[i].priority, r[i]);
        (#[trigger] after[i]) == balance(before[i], if i == winner {
            clipped(credit as int - sum_weights(before, r, TASKS as int))
        } else { credit })
    }
}

proof fn relate(t: Seq<Task>, r: Seq<bool>, plan: WeightedTurn, i: int)
    requires
        t.len() == TASKS, r.len() == TASKS,
        proposed(t, r, plan), 0 <= i < TASKS,
    ensures !plan.blocked@[i] == qualifies(t, r, i),
{
    if r[i] {
        assert(plan.credit@[i] == earned(t[i].priority, true));
        if best(plan.credit@, r, i) {
            assert forall |j: int| 0 <= j < TASKS && r[j] implies
                earned(t[j].priority, true) <= earned(t[i].priority, true) by {
                assert(plan.credit@[j] == earned(t[j].priority, true));
            }
        }
        if qualifies(t, r, i) {
            assert forall |j: int| 0 <= j < TASKS && r[j] implies
                plan.credit@[j] <= plan.credit@[i] by {
                assert(earned(t[j].priority, true) <= earned(t[i].priority, true));
            }
        }
    }
}

// Compose the two production functions with an arbitrary proposed slot.
// The choice of a slot and the separate CPU preflight are not modeled here.
fn weighted_step(
    tasks: &mut [Task; TASKS], blocked: &[bool; TASKS], free: usize, slot: usize,
) -> (ok: bool)
    ensures
        ok == qualifies(old(tasks)@, eligible(old(tasks)@, blocked@, free), slot as int),
        !ok ==> *final(tasks) == *old(tasks),
        ok ==> effect(old(tasks)@, final(tasks)@,
            eligible(old(tasks)@, blocked@, free), slot),
{
    let proposal = weighted_turn(&*tasks, blocked, free);
    proof {
        if slot < TASKS {
            relate(tasks@, eligible(tasks@, blocked@, free), proposal, slot as int);
        }
    }
    commit_winner(proposal, tasks, slot)
}

// Away from the two saturation points the total balance is unchanged,
// even if the runnable set changes between consecutive decisions.
spec fn raw(t: Task, ready: bool) -> int {
    t.priority.credit as int + if ready { share(t.priority) } else { 0 }
}

spec fn exact(t: Seq<Task>, r: Seq<bool>, winner: usize) -> bool {
    &&& forall |i: int| 0 <= i < TASKS ==> i32::MIN <= (#[trigger] raw(t[i], r[i])) <= i32::MAX
    &&& i32::MIN <= raw(t[winner as int], r[winner as int])
        - sum_weights(t, r, TASKS as int) <= i32::MAX
}

spec fn total(t: Seq<Task>, n: int) -> int
    decreases n,
{
    if n <= 0 { 0 }
    else { total(t, n - 1) + t[n - 1].priority.credit as int }
}

proof fn prefix(t: Seq<Task>, u: Seq<Task>, r: Seq<bool>, winner: usize, n: int)
    requires
        t.len() == TASKS, u.len() == TASKS, r.len() == TASKS,
        winner < TASKS, effect(t, u, r, winner), exact(t, r, winner), 0 <= n <= TASKS,
    ensures
        total(u, n) == total(t, n) + sum_weights(t, r, n)
            - if winner < n { sum_weights(t, r, TASKS as int) } else { 0 },
    decreases n,
{
    if n > 0 {
        prefix(t, u, r, winner, n - 1);
        let i = n - 1;
        assert(earned(t[i].priority, r[i]) as int == raw(t[i], r[i]));
        assert(u[i].priority.credit == raw(t[i], r[i])
            - if i == winner { sum_weights(t, r, TASKS as int) } else { 0 });
    }
}

proof fn conserved(t: Seq<Task>, u: Seq<Task>, r: Seq<bool>, winner: usize)
    requires
        t.len() == TASKS, u.len() == TASKS, r.len() == TASKS,
        winner < TASKS, effect(t, u, r, winner), exact(t, r, winner),
    ensures total(u, TASKS as int) == total(t, TASKS as int),
{
    prefix(t, u, r, winner, TASKS as int);
}

} // verus!
