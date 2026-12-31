//! Select and complete one futex enrollment on the CPU 0 task snapshot.
//! The kernel and Verus expand the same comparisons, scan, and update.

macro_rules! wake_source {
    ($step:ident, $scan:ident, $facts:ident) => {
        $step! {
            pub(super) fn candidate(wait: &Option<Wait>, identity: Identity, bits: u32) -> (out: Option<u64>)
            [ensures out == eligible_sequence(*wait, identity, bits),]
            {
                $facts! {
                    if let Some(wait) = *wait {
                        symmetric_overlap(wait.bits, bits);
                    }
                }
                match wait {
                    Some(wait) if wait.result.is_none() && wait.identity == identity
                        && wait.bits & bits != 0 => Some(wait.sequence),
                    _ => None,
                }
            }
        }

        $scan! {
            pub(super) fn select(tasks: &[Task; TASKS], identity: Identity, bits: u32)
                -> (out: Option<(usize, u64)>)
            [ensures oldest(tasks@, TASKS as int, identity, bits, out),]
            {
                let mut best: Option<(usize, u64)> = None;
                let mut slot = 0usize;
            }
            while [slot < TASKS]
            [
                invariant slot <= TASKS, oldest(tasks@, slot as int, identity, bits, best),
                decreases TASKS - slot,
            ] {
                let sequence = candidate(&tasks[slot].pending.futex, identity, bits);
                let next = match sequence {
                    Some(sequence) if best.is_none() || sequence < best.unwrap().1 => {
                        Some((slot, sequence))
                    }
                    _ => best,
                };
                $facts! { advance(tasks@, slot, identity, bits, best, next); }
                best = next;
                slot += 1;
            }
            { best }
        }

        $step! {
            fn wake_one(tasks: &mut [Task; TASKS], identity: Identity, bits: u32)
                -> (out: Option<(usize, u64)>)
            [
                ensures
                    oldest(old(tasks)@, TASKS as int, identity, bits, out),
                    published(old(tasks)@, final(tasks)@, out),
            ]
            {
                let selected = select(tasks, identity, bits);
                if let Some((slot, _)) = selected {
                    let mut wait = tasks[slot].pending.futex.unwrap();
                    wait.result = Some(Ok(0));
                    tasks[slot].pending.futex = Some(wait);
                }
                selected
            }
        }

        // A single caller owns the snapshot for the entire batch. A slot
        // with a published result cannot be selected again in this loop.
        $scan! {
            pub(super) fn wake_many(tasks: &mut [Task; TASKS], identity: Identity, bits: u32, limit: usize)
                -> (out: usize)
            [
                ensures
                    batch(old(tasks)@, final(tasks)@, identity, bits, out as int),
                    out <= limit,
                    out < limit ==> oldest(final(tasks)@, TASKS as int, identity, bits, None),
            ]
            {
                let mut delivered = 0usize;
                $facts! { empty_batch(tasks@, identity, bits); }
            }
            while [delivered < limit]
            [
                invariant delivered <= limit,
                    batch(old(tasks)@, tasks@, identity, bits, delivered as int),
                decreases limit - delivered,
            ] {
                $facts!(snapshot before, tasks);
                let winner = wake_one(tasks, identity, bits);
                if winner.is_none() {
                    return delivered;
                }
                $facts! {
                    extend_batch(old(tasks)@, before@, tasks@, identity, bits, delivered, winner);
                }
                delivered += 1;
            }
            { delivered }
        }

        $scan! {
            pub(super) fn expire_all(tasks: &mut [Task; TASKS], now: Clock) -> (out: ())
            [ensures final(tasks)@ == sampled(old(tasks)@, now),]
            {
                let mut index = 0usize;
            }
            while [index < TASKS]
            [
                invariant
                    index <= TASKS,
                    forall |i: int| 0 <= i < TASKS ==> #[trigger] tasks@[i] ==
                        if i < index { sample_task(old(tasks)@[i], now) } else { old(tasks)@[i] },
                decreases TASKS - index,
            ] {
                if let Some(mut wait) = tasks[index].pending.futex {
                    expire(&mut wait, now);
                    tasks[index].pending.futex = Some(wait);
                }
                index += 1;
            }
            {
                $facts! { assert(tasks@ =~= sampled(old(tasks)@, now)); }
            }
        }

        $step! {
            pub(super) fn wake(tasks: &mut [Task; TASKS], identity: Identity, bits: u32,
                               limit: usize, now: Clock) -> (out: usize)
            [
                ensures
                    batch(sampled(old(tasks)@, now), final(tasks)@, identity, bits, out as int),
                    out == exact_count(sampled(old(tasks)@, now), identity, bits, limit),
            ]
            {
                expire_all(tasks, now);
                $facts!(snapshot fresh, tasks);
                let delivered = wake_many(tasks, identity, bits, limit);
                $facts! {
                    batch_count(fresh@, tasks@, identity, bits, limit, delivered);
                }
                delivered
            }
        }
    };
}

macro_rules! native_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

macro_rules! native_scan {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] { $($start:tt)* }
        while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($end:tt)* }) => {
        $vis fn $name($($args)*) -> $ret {
            $($start)*
            while $($condition)* $body
            $($end)*
        }
    };
}

macro_rules! native_facts {
    ($($proof:tt)*) => {};
}

use super::{AGAIN, Clock, Identity, Wait, expire};
use crate::{TASKS, Task};

const _: () = assert!(matches!(TASKS, 16 | 32));
wake_source!(native_step, native_scan, native_facts);
transfer_source!(native_step, native_scan, native_facts);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::Key;

    #[test]
    fn overlapping_masks_skip_completed_and_choose_the_first_slot_on_a_tie() {
        let mut tasks = [const { Task::empty() }; TASKS];
        let key = Identity::Address(Key::NONE, 4, false);
        let put = |tasks: &mut [Task; TASKS], slot: usize, identity, sequence, bits, result| {
            tasks[slot].pending.futex = Some(Wait {
                identity,
                sequence,
                bits,
                deadline: None,
                restartable: true,
                result,
            });
        };
        put(
            &mut tasks,
            2,
            Identity::Address(Key::NONE, 4, true),
            1,
            1,
            None,
        );
        put(&mut tasks, 3, key, 2, 4, None);
        put(&mut tasks, 4, key, 3, 1, Some(Err(110)));
        put(&mut tasks, 5, key, 4, 1, Some(Ok(0)));
        put(&mut tasks, 8, key, 5, 3, None);
        put(&mut tasks, 1, key, 5, 1, None);
        put(&mut tasks, TASKS - 1, key, 6, 3, None);

        assert_eq!(wake_one(&mut tasks, key, 1), Some((1, 5)));
        assert_eq!(tasks[1].pending.futex.unwrap().result, Some(Ok(0)));
        assert_eq!(tasks[8].pending.futex.unwrap().result, None);
        assert_eq!(tasks[4].pending.futex.unwrap().result, Some(Err(110)));
        assert_eq!(wake_one(&mut tasks, key, 1), Some((8, 5)));
        assert_eq!(wake_one(&mut tasks, key, 1), Some((TASKS - 1, 6)));
        assert_eq!(wake_one(&mut tasks, key, 1), None);
        assert_eq!(tasks[2].pending.futex.unwrap().result, None);
        assert_eq!(tasks[3].pending.futex.unwrap().result, None);
    }

    #[test]
    fn wake_batch_expires_before_selecting_and_counts_only_new_completions() {
        use crate::futex::enrollment::Deadline;
        let mut tasks = [const { Task::empty() }; TASKS];
        let key = Identity::Address(Key::NONE, 4, false);
        let other = Identity::Address(Key::NONE, 8, false);
        let now = Clock {
            monotonic: 20,
            offset: 5,
        };
        for (slot, sequence, identity, bits, deadline) in [
            (
                0,
                1,
                key,
                1,
                Some(Deadline {
                    nanos: 25,
                    realtime: true,
                }),
            ),
            (1, 8, key, 2, None),
            (5, 4, key, 3, None),
            (6, 3, key, 4, None),
            (7, 6, key, 1, None),
            (
                8,
                2,
                other,
                3,
                Some(Deadline {
                    nanos: 20,
                    realtime: false,
                }),
            ),
            (
                TASKS - 1,
                5,
                key,
                3,
                Some(Deadline {
                    nanos: 21,
                    realtime: false,
                }),
            ),
        ] {
            tasks[slot].pending.futex = Some(Wait {
                identity,
                sequence,
                bits,
                deadline,
                restartable: true,
                result: None,
            });
        }
        assert_eq!(wake(&mut tasks, key, 3, 2, now), 2);
        for (slot, expected) in [
            (0, Some(Err(110))),
            (1, None),
            (5, Some(Ok(0))),
            (6, None),
            (7, None),
            (8, Some(Err(110))),
            (TASKS - 1, Some(Ok(0))),
        ] {
            assert_eq!(tasks[slot].pending.futex.unwrap().result, expected);
        }
        let later = Clock {
            monotonic: 21,
            offset: 0,
        };
        assert_eq!(wake(&mut tasks, key, u32::MAX, 0, later), 0);
        assert_eq!(wake(&mut tasks, key, u32::MAX, usize::MAX, later), 3);
        assert_eq!(wake(&mut tasks, key, u32::MAX, usize::MAX, later), 0);
        assert_eq!(wake(&mut tasks, other, 3, 1, later), 0);
        assert_eq!(tasks[0].pending.futex.unwrap().result, Some(Err(110)));
        assert_eq!(tasks[TASKS - 1].pending.futex.unwrap().result, Some(Ok(0)));
    }
}
