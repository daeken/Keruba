//! Read-only scheduling decisions. Each scan uses the same fields, cursor
//! updates, exit conditions and masks in the image and in Verus.
macro_rules! selection_source {
    ($scan:ident, $proof:ident) => {
        $scan! {
            pub(super) fn select(
                tasks: &[Task; TASKS], blocked: &[bool; TASKS], start: usize, free: usize,
            ) -> (result: (usize, Option<usize>))
            [
                requires start < TASKS,
                ensures
                    result.0 < TASKS,
                    first(tasks, blocked, free, start, result.0, result.1),
                    advances(tasks, blocked, free, start, result.0, result.1),
            ]
            {
                let mut i = start;
                let mut visited = 0usize;
            }
            while [visited < TASKS]
            [
                invariant
                    i < TASKS, start < TASKS, visited <= TASKS,
                    i as int == at(start as int, visited as int),
                    skipped(tasks, blocked, free, start, visited as int),
                decreases TASKS - visited,
            ] {
                let t = &tasks[i];
                let next = if i + 1 == TASKS { 0 } else { i + 1 };
                // Retrying a syscall needs only CPU 0's service loop.
                // Any later user entry still goes through choose_cpu.
                if matches!(t.state, State::Live) && t.context.is_some() && !blocked[i]
                    && (t.pending.is_some() || t.affinity & free != 0)
                {
                    $proof! { picked(tasks, blocked, free, start, visited, i, next); }
                    return (next, Some(i));
                }
                $proof! { skipped_one(tasks, blocked, free, start, visited, i); }
                i = next;
                visited += 1;
            }
            { (i, None) }
        }

        $scan! {
            fn local_peer(tasks: &[Task; TASKS], selected: usize) -> (found: bool)
            [
                requires selected < TASKS,
                ensures found == peer_in(tasks, selected, TASKS as int),
            ]
            { let mut j = 0usize; }
            while [j < TASKS]
            [
                invariant j <= TASKS, selected < TASKS, !peer_in(tasks, selected, j as int),
                decreases TASKS - j,
            ] {
                let t = &tasks[j];
                if j != selected && matches!(t.state, State::Live) && t.context.is_some()
                    && t.pending.is_none() && t.affinity & 1 != 0
                {
                    $proof! { assert(contender(tasks, selected, j as int)); }
                    return true;
                }
                j += 1;
            }
            { false }
        }

        $scan! {
            pub(super) fn choose_cpu(
                tasks: &[Task; TASKS], selected: usize, free: usize,
            ) -> (cpu: Option<usize>)
            [
                requires selected < TASKS,
                ensures placement(tasks, selected, free, cpu),
            ]
            {
                // Keep a lone task local. Prefer the first available worker
                // when another runnable thread can use CPU 0.
                let mask = tasks[selected].affinity;
                let local = mask & 1 != 0 && free & 1 != 0;
                $proof! { assert(1usize << 0usize == 1usize) by (bit_vector); }
                if local && (mask & free == 1 || !local_peer(tasks, selected)) {
                    $proof! { if mask & free == 1 { only_local(mask, free); } }
                    return Some(0);
                }
                let mut n = 1usize;
            }
            while [n < MAX_CPUS]
            [
                invariant
                    1 <= n <= MAX_CPUS, selected < TASKS, mask == tasks@[selected as int].affinity,
                    local == allowed(mask, free, 0),
                    local ==> peer_in(tasks, selected, TASKS as int),
                    !has_worker(mask, free, n as int),
                decreases MAX_CPUS - n,
            ] {
                let bit = 1usize << n;
                if mask & bit != 0 && free & bit != 0 {
                    $proof! { assert(allowed(mask, free, n as int)); }
                    return Some(n);
                }
                n += 1;
            }
            { if local { Some(0) } else { None } }
        }
    };
}

// Bind the raw scan to the context read through the very same immutable
// task array. After signal delivery, re-read the identity and use the
// current affinity, pending state and free CPUs for the user turn.
macro_rules! placement_source {
    ($step:ident) => {
        $step! {
            pub(super) fn pick(
                tasks: &[Task; TASKS], blocked: &[bool; TASKS], start: usize, free: usize,
            ) -> (result: (usize, Option<Choice>))
            [
                requires start < TASKS,
                ensures
                    result.0 < TASKS,
                    first(tasks, blocked, free, start, result.0, chosen_slot(result.1)),
                    advances(tasks, blocked, free, start, result.0, chosen_slot(result.1)),
                    match result.1 {
                        None => true,
                        Some(winner) => present(tasks, winner),
                    },
            ]
            {
                let (next, selected) = select(tasks, blocked, start, free);
                let winner = match selected {
                    Some(i) => tasks[i].choice(i),
                    None => None,
                };
                (next, winner)
            }
        }

        $step! {
            pub(super) fn place(
                tasks: &[Task; TASKS], winner: Choice, free: usize,
            ) -> (placed: Option<Choice>)
            [
                ensures
                    match placed {
                        None => !ready(tasks, winner)
                            || placement(tasks, winner.owner.task, free, None),
                        Some(entry) => {
                            &&& ready(tasks, winner)
                            &&& entry == Choice {
                                owner: Recipient { cpu: entry.owner.cpu, ..winner.owner }, ..winner
                            }
                            &&& placement(tasks, winner.owner.task, free, Some(entry.owner.cpu))
                        },
                    },
            ]
            {
                let i = winner.owner.task;
                if i >= TASKS || tasks[i].pending.is_some() {
                    return None;
                }
                let cpu = choose_cpu(tasks, i, free)?;
                winner.admit(tasks[i].choice(i), cpu)
            }
        }
    };
}

// Both choices refer to their saved identities. The preferred order
// gives CPU 0 to the second thread and a worker to the first. When the
// second thread needs the worker, try the same two winners in reverse
// CPU positions. Never skip a scheduling choice to fill a CPU.
#[allow(unused_macros)]
macro_rules! peer_source {
    ($step:ident, $proof:ident) => {
        $step! {
            fn split_cpus(
                tasks: &[Task; TASKS], lead: Choice, winner: Choice, free: usize, local_first: bool,
            ) -> (out: Option<(Choice, Choice)>)
            [
                ensures
                    match out {
                        None => !fits(tasks, lead, winner, free, local_first),
                        Some((a, b)) => assigned(tasks, lead, winner, free, local_first, a, b),
                    },
            ]
            {
                let local = free & 1usize;
                let workers = free & !1usize;
                let first = place(tasks, lead, if local_first { local } else { workers })?;
                let second = place(tasks, winner, if local_first { workers } else { local })?;
                $proof! {
                    partition(tasks@[lead.owner.task as int].affinity, free, local_first, first.owner.cpu);
                    partition(tasks@[winner.owner.task as int].affinity, free, !local_first, second.owner.cpu);
                }
                Some((first, second))
            }
        }

        $step! {
            fn place_peer(
                tasks: &[Task; TASKS], lead: Choice, winner: Choice, free: usize, shared: u64,
            ) -> (out: Option<(Choice, Choice)>)
            [
                ensures
                    match out {
                        None => !can_team(tasks, lead, winner, free, shared),
                        Some(pair) => admitted_peer(tasks, lead, winner, free, shared, pair),
                    },
            ]
            {
                let a = lead.owner;
                let b = winner.owner;
                if a.task >= TASKS || b.task >= TASKS || a.task == b.task
                    || a.leader != b.leader || a.pid != b.pid
                    || a.vm != b.vm || a.generation != b.generation
                {
                    return None;
                }
                let signals = &tasks[b.task].signals;
                if (signals.pending() | shared) & !signals.mask() != 0 {
                    return None;
                }
                if let Some(pair) = split_cpus(tasks, lead, winner, free, false) {
                    return Some(pair);
                }
                split_cpus(tasks, lead, winner, free, true)
            }
        }

        $step! {
            pub(super) fn pick_peer(
                tasks: &[Task; TASKS], blocked: &[bool; TASKS], start: usize,
                free: usize, lead: Choice, shared: u64,
            ) -> (out: (usize, Option<(Choice, Choice)>))
            [
                requires start < TASKS,
                ensures
                    out.0 < TASKS,
                    match out.1 {
                        None => {
                            &&& out.0 == start
                            &&& first(tasks, blocked, free, start, start, None)
                                || exists |n: usize, w: Choice| #[trigger]
                                    refused_peer(tasks, blocked, start, free, lead, shared, n, w)
                        },
                        Some(peer) => {
                            &&& first(tasks, blocked, free, start, out.0, Some(peer.1.owner.task))
                            &&& advances(tasks, blocked, free, start, out.0, Some(peer.1.owner.task))
                            &&& exists |winner: Choice| #[trigger]
                                admitted_peer(tasks, lead, winner, free, shared, peer)
                        }
                    },
            ]
            {
                let (next, selected) = pick(tasks, blocked, start, free);
                let Some(winner) = selected else { return (start, None); };
                let Some(peer) = place_peer(tasks, lead, winner, free, shared) else {
                    $proof! {
                        assert(refused_peer(tasks, blocked, start, free, lead, shared, next, winner));
                    }
                    return (start, None);
                };
                $proof! { assert(admitted_peer(tasks, lead, winner, free, shared, peer)); }
                (next, Some(peer))
            }
        }

        // After one trap has been dispatched, the second thread might
        // have gone away. A different image can occupy the same slot.
        $step! {
            pub(super) fn pending_return(tasks: &[Task; TASKS], expected: Choice) -> (out: bool)
            [ensures out == present(tasks, expected),]
            {
                let i = expected.owner.task;
                i < TASKS && expected.admit(tasks[i].choice(i), expected.owner.cpu).is_some()
            }
        }
    };
}

macro_rules! native_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

macro_rules! native_scan {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] { $($start:tt)* }
        while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($end:tt)* }) => {
        $vis fn $name($($args)*) -> $ret {
            $($start)*
            while $($condition)* $body
            $($end)*
        }
    };
}

macro_rules! native_proof {
    ($($proof:tt)*) => {};
}

use super::{Choice, MAX_CPUS, State, TASKS, Task};
const _: () = assert!(matches!(TASKS, 16 | 32 | 64) && matches!(MAX_CPUS, 4 | 8));
selection_source!(native_scan, native_proof);
placement_source!(native_step);
#[cfg(any(test, feature = "paired"))]
peer_source!(native_step, native_proof);

#[cfg(test)]
#[path = "selection_tests.rs"]
mod tests;
