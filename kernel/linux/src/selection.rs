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
const _: () = assert!(matches!(TASKS, 16 | 32) && MAX_CPUS == 4);
selection_source!(native_scan, native_proof);
placement_source!(native_step);

#[cfg(test)]
#[path = "selection_tests.rs"]
mod tests;
