//! Select and complete one futex enrollment on the CPU 0 task snapshot.
//! The kernel and Verus expand the same comparisons, scan, and update.

macro_rules! wake_source {
    ($step:ident, $scan:ident, $facts:ident) => {
        $step! {
            fn candidate(wait: &Option<Wait>, identity: Identity, bits: u32) -> (out: Option<u64>)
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
            fn select(tasks: &[Task; TASKS], identity: Identity, bits: u32)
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
            pub(super) fn wake_one(tasks: &mut [Task; TASKS], identity: Identity, bits: u32)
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

use super::{Identity, Wait};
use crate::{TASKS, Task};

const _: () = assert!(matches!(TASKS, 16 | 32));
wake_source!(native_step, native_scan, native_facts);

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
}
