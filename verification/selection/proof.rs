//! Abstract the task payloads. Model a read of the current recipient,
//! principal and translation binding. Registers stay opaque throughout.
#![no_std]
#![allow(dead_code)]
#[path = "../../kernel/linux/src/cpu_capacity.rs"]
mod cpu_capacity;

use vstd::prelude::*;

#[macro_use]
#[path = "../../kernel/linux/src/selection.rs"]
mod production;

#[macro_use]
#[path = "../../kernel/linux/src/recipient.rs"]
mod recipient;

#[macro_use]
#[path = "../../kernel/linux/src/scheduler/return_pair.rs"]
mod returns;

macro_rules! checked_data {
    ($($item:tt)*) => { verus! { $($item)* } };
}
macro_rules! omit_pair_moves {
    ($($methods:tt)*) => {};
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
macro_rules! checked_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
    };
}

mod capacity {
    use vstd::prelude::*;
    super::cpu_capacity::cpu_capacity_source!(checked_data);
}

recipient_source!(checked_data, omit_pair_moves);
choice_source!(checked_choice);

macro_rules! checked_scan {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] { $($start:tt)* }
        while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($end:tt)* }) => {
        verus! {
            fn $name($($args)*) -> ($result: $ret)
                $($contract)*
            {
                $($start)*
                while $($condition)* $($invariants)* $body
                $($end)*
            }
        }
    };
}
macro_rules! facts {
    ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
}

selection_source!(checked_scan, facts);
placement_source!(checked_step);
peer_source!(checked_step, facts);
include!("returns.rs");

verus! {

#[cfg(not(any(server_root, xavier_root)))]
const TASKS: usize = 16;
#[cfg(all(server_root, not(xavier_root)))]
const TASKS: usize = 32;
#[cfg(xavier_root)]
const TASKS: usize = 64;
const MAX_CPUS: usize = capacity::CPUS;

#[derive(PartialEq, Eq)]
enum State {
    Free,
    Live,
    Stopped,
    Zombie(u32),
    Vfork,
}
struct Task {
    state: State,
    context: Option<Choice>,
    pending: Option<()>,
    affinity: usize,
    signals: Signals,
}

// Project the two thread-local observations used by the peer check.
// The caller separately supplies a snapshot of process-pending bits.
struct Signals {
    pending: u64,
    mask: u64,
}

impl Signals {
    fn pending(&self) -> (out: u64)
        ensures out == self.pending,
    {
        self.pending
    }

    fn mask(&self) -> (out: u64)
        ensures out == self.mask,
    {
        self.mask
    }
}

// The real Task::choice reads these fields from Task, its two keys and
// ThreadContext. Model the projection, including the supplied array index.
spec fn snapshot(t: &Task, i: usize) -> Option<Choice> {
    if t.state == State::Live && t.context.is_some() {
        let c = t.context.unwrap();
        Some(Choice { owner: Recipient { task: i, ..c.owner }, ..c })
    } else {
        None
    }
}

impl Task {
    fn choice(&self, i: usize) -> (c: Option<Choice>)
        ensures c == snapshot(self, i),
    {
        if !matches!(self.state, State::Live) { return None; }
        let c = self.context?;
        Some(Choice { owner: Recipient { task: i, ..c.owner }, ..c })
    }
}

spec fn chosen_slot(choice: Option<Choice>) -> Option<usize> {
    match choice {
        Some(winner) => Some(winner.owner.task),
        None => None,
    }
}

spec fn present(tasks: &[Task; TASKS], winner: Choice) -> bool {
    let i = winner.owner.task;
    &&& i < TASKS
    &&& snapshot(&tasks@[i as int], i) == Some(winner)
}

spec fn ready(tasks: &[Task; TASKS], winner: Choice) -> bool {
    &&& present(tasks, winner)
    &&& tasks@[winner.owner.task as int].pending.is_none()
}

spec fn at(start: int, n: int) -> int {
    if start + n >= TASKS { start + n - TASKS } else { start + n }
}

spec fn rank(start: int, i: int) -> int {
    if i < start { i + TASKS - start } else { i - start }
}

spec fn eligible(tasks: &[Task; TASKS], blocked: &[bool; TASKS], free: usize, i: int) -> bool {
    let t = &tasks@[i];
    &&& t.state == State::Live
    &&& t.context.is_some()
    &&& !blocked@[i]
    &&& (t.pending.is_some() || t.affinity & free != 0)
}

spec fn skipped(tasks: &[Task; TASKS], blocked: &[bool; TASKS], free: usize, start: usize, n: int) -> bool {
    forall |j: int| 0 <= j < TASKS && rank(start as int, j) < n ==>
        !#[trigger] eligible(tasks, blocked, free, j)
}

spec fn first(tasks: &[Task; TASKS], blocked: &[bool; TASKS], free: usize, start: usize,
              next: usize, task: Option<usize>) -> bool {
    match task {
        None => next == start && (forall |i: int| 0 <= i < TASKS ==>
                    !#[trigger] eligible(tasks, blocked, free, i)),
        Some(i) => {
            &&& i < TASKS
            &&& eligible(tasks, blocked, free, i as int)
            &&& skipped(tasks, blocked, free, start, rank(start as int, i as int))
            &&& next as int == at(i as int, 1)
        },
    }
}

// Every eligible task other than the winner moves closer to the cursor.
// This step decreases its rank even when the other slots change between turns.
spec fn advances(tasks: &[Task; TASKS], blocked: &[bool; TASKS], free: usize, start: usize,
                 next: usize, task: Option<usize>) -> bool {
    forall |j: int| 0 <= j < TASKS && task != Some(j as usize) &&
        #[trigger] eligible(tasks, blocked, free, j) ==>
        0 <= rank(next as int, j) < rank(start as int, j) < TASKS
}

proof fn skipped_one(tasks: &[Task; TASKS], blocked: &[bool; TASKS], free: usize,
                     start: usize, n: usize, i: usize)
    requires
        start < TASKS, n < TASKS, i < TASKS,
        i as int == at(start as int, n as int),
        skipped(tasks, blocked, free, start, n as int),
        !eligible(tasks, blocked, free, i as int),
    ensures skipped(tasks, blocked, free, start, n as int + 1),
{
    assert forall |j: int| 0 <= j < TASKS && rank(start as int, j) < n + 1 implies
        !#[trigger] eligible(tasks, blocked, free, j) by {
        if rank(start as int, j) == n { assert(j == i); }
    }
}

proof fn picked(tasks: &[Task; TASKS], blocked: &[bool; TASKS], free: usize,
                start: usize, n: usize, i: usize, next: usize)
    requires
        start < TASKS, n < TASKS, i < TASKS,
        i as int == at(start as int, n as int), next as int == at(i as int, 1),
        skipped(tasks, blocked, free, start, n as int),
        eligible(tasks, blocked, free, i as int),
    ensures
        first(tasks, blocked, free, start, next, Some(i)),
        advances(tasks, blocked, free, start, next, Some(i)),
{
    assert(rank(start as int, i as int) == n);
    assert forall |j: int| 0 <= j < TASKS && Some(i) != Some(j as usize) &&
        #[trigger] eligible(tasks, blocked, free, j) implies
        0 <= rank(next as int, j) < rank(start as int, j) < TASKS by {
        assert(i != j);
        assert(rank(start as int, j) > n);
    }
}

spec fn contender(tasks: &[Task; TASKS], selected: usize, j: int) -> bool {
    let t = &tasks@[j];
    &&& selected != j
    &&& t.state == State::Live
    &&& t.context.is_some()
    &&& t.pending.is_none()
    &&& t.affinity & 1 != 0
}

spec fn peer_in(tasks: &[Task; TASKS], selected: usize, end: int) -> bool {
    exists |j: int| 0 <= j < end && #[trigger] contender(tasks, selected, j)
}

spec fn allowed(mask: usize, free: usize, n: int) -> bool {
    let bit = 1usize << (n as usize);
    mask & bit != 0 && free & bit != 0
}

spec fn has_worker(mask: usize, free: usize, end: int) -> bool {
    exists |j: int| 1 <= j < end && #[trigger] allowed(mask, free, j)
}

spec fn placement(tasks: &[Task; TASKS], selected: usize, free: usize, cpu: Option<usize>) -> bool {
    let mask = tasks@[selected as int].affinity;
    let peer = peer_in(tasks, selected, TASKS as int);
    let local = allowed(mask, free, 0);
    let worker = has_worker(mask, free, MAX_CPUS as int);
    match cpu {
        None => !local && !worker,
        Some(n) => {
            &&& n < MAX_CPUS
            &&& allowed(mask, free, n as int)
            &&& if n == 0 {
                !peer || !worker
            } else {
                (!local || peer) && !has_worker(mask, free, n as int)
            }
        },
    }
}

spec fn side(free: usize, local: bool) -> usize {
    if local { free & 1usize } else { free & !1usize }
}

spec fn fits(tasks: &[Task; TASKS], lead: Choice, winner: Choice, free: usize, local: bool) -> bool {
    &&& ready(tasks, lead) && ready(tasks, winner)
    &&& !placement(tasks, lead.owner.task, side(free, local), None)
    &&& !placement(tasks, winner.owner.task, side(free, !local), None)
}

spec fn placed_on(tasks: &[Task; TASKS], old: Choice, actual: Choice,
                  free: usize, local: bool) -> bool {
    let n = actual.owner.cpu;
    &&& actual == Choice { owner: Recipient { cpu: n, ..old.owner }, ..old }
    &&& placement(tasks, old.owner.task, side(free, local), Some(n))
    &&& allowed(tasks@[old.owner.task as int].affinity, free, n as int)
    &&& (n == 0) == local
}

spec fn assigned(tasks: &[Task; TASKS], lead: Choice, winner: Choice, free: usize, local: bool,
                 a: Choice, b: Choice) -> bool {
    &&& fits(tasks, lead, winner, free, local)
    &&& placed_on(tasks, lead, a, free, local)
    &&& placed_on(tasks, winner, b, free, !local)
    &&& a.owner.cpu != b.owner.cpu
}

spec fn partners(tasks: &[Task; TASKS], lead: Choice, winner: Choice, shared: u64) -> bool {
    let a = lead.owner;
    let b = winner.owner;
    let signals = tasks@[b.task as int].signals;
    &&& ready(tasks, lead) && ready(tasks, winner) && a.task != b.task
    &&& a.leader == b.leader && a.pid == b.pid
    &&& a.vm == b.vm && a.generation == b.generation
    &&& (signals.pending | shared) & !signals.mask == 0
}

spec fn can_team(tasks: &[Task; TASKS], lead: Choice, winner: Choice, free: usize, shared: u64) -> bool {
    &&& partners(tasks, lead, winner, shared)
    &&& fits(tasks, lead, winner, free, false) || fits(tasks, lead, winner, free, true)
}

spec fn admitted_peer(tasks: &[Task; TASKS], lead: Choice, winner: Choice, free: usize,
                      shared: u64, pair: (Choice, Choice)) -> bool {
    &&& can_team(tasks, lead, winner, free, shared)
    &&& assigned(tasks, lead, winner, free,
        !fits(tasks, lead, winner, free, false), pair.0, pair.1)
}

spec fn refused_peer(tasks: &[Task; TASKS], blocked: &[bool; TASKS], start: usize,
                     free: usize, lead: Choice, shared: u64, next: usize, winner: Choice) -> bool {
    &&& first(tasks, blocked, free, start, next, Some(winner.owner.task))
    &&& present(tasks, winner)
    &&& !can_team(tasks, lead, winner, free, shared)
}

proof fn partition(mask: usize, free: usize, local: bool, n: usize)
    requires n < MAX_CPUS, allowed(mask, side(free, local), n as int),
    ensures allowed(mask, free, n as int), (n == 0) == local,
{
    if local {
        assert(n == 0 && free & (1usize << n) != 0) by (bit_vector)
            requires n < 8usize, (free & 1usize) & (1usize << n) != 0;
    } else {
        assert(n != 0 && free & (1usize << n) != 0) by (bit_vector)
            requires n < 8usize, (free & !1usize) & (1usize << n) != 0;
    }
}

// Any legal local/worker assignment for these exact two choices rules
// out the refusal condition, even if one choice normally takes the CPU
// needed by the other.
proof fn on_side(tasks: &[Task; TASKS], i: usize, free: usize, n: usize)
    requires i < TASKS, n < MAX_CPUS, allowed(tasks@[i as int].affinity, free, n as int),
    ensures !placement(tasks, i, side(free, n == 0), None),
{
    let mask = tasks@[i as int].affinity;
    if n == 0 {
        assert((free & 1usize) & 1usize != 0usize && (1usize << 0usize) == 1usize) by (bit_vector)
            requires free & (1usize << 0usize) != 0;
        assert(allowed(mask, side(free, true), 0));
    } else {
        assert((free & !1usize) & (1usize << n) != 0) by (bit_vector)
            requires 1usize <= n < 8usize, free & (1usize << n) != 0;
        assert(allowed(mask, side(free, false), n as int));
        assert(has_worker(mask, side(free, false), MAX_CPUS as int));
    }
}

proof fn legal_assignment(tasks: &[Task; TASKS], lead: Choice, winner: Choice,
                          free: usize, shared: u64, a: usize, b: usize)
    requires
        partners(tasks, lead, winner, shared),
        a < MAX_CPUS, b < MAX_CPUS, (a == 0) != (b == 0),
        allowed(tasks@[lead.owner.task as int].affinity, free, a as int),
        allowed(tasks@[winner.owner.task as int].affinity, free, b as int),
    ensures can_team(tasks, lead, winner, free, shared),
{
    on_side(tasks, lead.owner.task, free, a);
    on_side(tasks, winner.owner.task, free, b);
    assert(fits(tasks, lead, winner, free, a == 0));
}

proof fn only_local(mask: usize, free: usize)
    requires mask & free == 1,
    ensures !has_worker(mask, free, MAX_CPUS as int),
{
    assert forall |j: int| 1 <= j < MAX_CPUS implies !#[trigger] allowed(mask, free, j) by {
        let n = j as usize;
        assert(mask & (1usize << n) == 0 || free & (1usize << n) == 0) by (bit_vector)
            requires mask & free == 1, 1usize <= n < 8usize;
    }
}

spec fn set(bits: usize, n: usize) -> bool {
    bits & (1usize << n) != 0
}

proof fn common_bit(bits: usize, end: usize)
    requires end <= MAX_CPUS, 0 < bits < (1usize << end),
    ensures exists |n: usize| n < end && #[trigger] set(bits, n),
    decreases end,
{
    if end == 0 {
        assert(1usize << 0usize == 1usize) by (bit_vector);
    } else {
        let n = (end - 1) as usize;
        if set(bits, n) {
            assert(n < end && set(bits, n));
        } else {
            assert(bits < (1usize << n)) by (bit_vector)
                requires n < 8usize, end == n + 1, bits < (1usize << end),
                    bits & (1usize << n) == 0;
            common_bit(bits, n);
        }
    }
}

// A fresh user turn (no pending service) has an actual placement when
// the free mask represents the supported CPUs and the view stays fixed.
proof fn placeable(tasks: &[Task; TASKS], blocked: &[bool; TASKS], free: usize,
                   start: usize, next: usize, i: usize, cpu: Option<usize>)
    requires
        free < (1usize << MAX_CPUS),
        first(tasks, blocked, free, start, next, Some(i)),
        tasks@[i as int].pending.is_none(),
        placement(tasks, i, free, cpu),
    ensures cpu.is_some(),
{
    let mask = tasks@[i as int].affinity;
    let common = mask & free;
    assert(common <= free) by (bit_vector) requires common == mask & free;
    assert(common != 0);
    common_bit(common, MAX_CPUS);
    let n = choose |n: usize| n < MAX_CPUS && set(common, n);
    assert(mask & (1usize << n) != 0 && free & (1usize << n) != 0) by (bit_vector)
        requires (mask & free) & (1usize << n) != 0;
    assert(allowed(mask, free, n as int));
    if n != 0 {
        assert(has_worker(mask, free, MAX_CPUS as int));
    }
}

// Different snapshots may have completely different tasks, masks,
// blocked sets and pending calls. Only the cursor connects decisions.
struct Decision {
    tasks: [Task; TASKS],
    blocked: [bool; TASKS],
    free: usize,
    start: usize,
    next: usize,
    winner: Option<usize>,
}

spec fn continuous(d: &Decision, target: usize) -> bool {
    &&& d.start < TASKS
    &&& d.next < TASKS
    &&& eligible(&d.tasks, &d.blocked, d.free, target as int)
    &&& advances(&d.tasks, &d.blocked, d.free, d.start, d.next, d.winner)
}

proof fn within_round(rounds: Seq<Decision>, target: usize, k: int)
    requires
        target < TASKS, rounds.len() == TASKS,
        forall |i: int| 0 <= i < TASKS ==> #[trigger] continuous(&rounds[i], target),
        forall |i: int| 0 <= i < TASKS - 1 ==> #[trigger] rounds[i].next == rounds[i+1].start,
        0 <= k < TASKS,
        k + rank(rounds[k].start as int, target as int) < TASKS,
    ensures
        exists |i: int| k <= i < TASKS && #[trigger] rounds[i].winner == Some(target),
    decreases TASKS - k,
{
    let d = &rounds[k];
    assert(continuous(d, target));
    if d.winner != Some(target) {
        assert(0 <= rank(d.next as int, target as int) < rank(d.start as int, target as int));
        assert(k + 1 < TASKS);
        within_round(rounds, target, k + 1);
    }
}

proof fn bounded_selection(rounds: Seq<Decision>, target: usize)
    requires
        target < TASKS, rounds.len() == TASKS,
        forall |i: int| 0 <= i < TASKS ==> #[trigger] continuous(&rounds[i], target),
        forall |i: int| 0 <= i < TASKS - 1 ==> #[trigger] rounds[i].next == rounds[i+1].start,
    ensures
        exists |i: int| 0 <= i < TASKS && #[trigger] rounds[i].winner == Some(target),
{
    assert(continuous(&rounds[0], target));
    within_round(rounds, target, 0);
}

}
