//! Verify the executable wake step on the task fields it observes.
#![no_std]
#![allow(dead_code)]
use vstd::prelude::*;

#[macro_use]
#[path = "../../kernel/linux/src/futex/selection.rs"]
mod production;

macro_rules! checked_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($out: $ret) $($contract)* $body }
    };
}

macro_rules! checked_scan {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] { $($start:tt)* }
        while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($end:tt)* }) => {
        verus! {
            fn $name($($args)*) -> ($out: $ret) $($contract)* {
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

wake_source!(checked_step, checked_scan, facts);

verus! {

#[cfg(not(server_root))]
const TASKS: usize = 16;
#[cfg(server_root)]
const TASKS: usize = 32;

// Tokens stand for the equality classes of the production identities.
type Identity = u64;

#[derive(Clone, Copy)]
struct Deadline {
    nanos: u64,
    realtime: bool,
}

#[derive(Clone, Copy)]
struct Wait {
    identity: Identity,
    sequence: u64,
    bits: u32,
    deadline: Option<Deadline>,
    restartable: bool,
    result: Option<Result<usize, i32>>,
}

struct Pending {
    futex: Option<Wait>,
    other: int,
}

struct Task {
    pending: Pending,
    other: int,
}

proof fn symmetric_overlap(enrolled: u32, wake: u32)
    ensures (enrolled & wake != 0) == (wake & enrolled > 0),
{
    assert((enrolled & wake != 0) == (wake & enrolled > 0)) by (bit_vector);
}

spec fn eligible_sequence(wait: Option<Wait>, identity: Identity, bits: u32) -> Option<u64> {
    match wait {
        None => None,
        Some(w) => if w.result == None && w.identity == identity && (bits & w.bits) > 0 {
            Some(w.sequence)
        } else {
            None
        },
    }
}

spec fn score(tasks: Seq<Task>, slot: int, identity: Identity, bits: u32) -> Option<u64> {
    eligible_sequence(tasks[slot].pending.futex, identity, bits)
}

spec fn oldest(tasks: Seq<Task>, end: int, identity: Identity, bits: u32,
               winner: Option<(usize, u64)>) -> bool {
    match winner {
        None => forall |i: int| 0 <= i < end ==> #[trigger] score(tasks, i, identity, bits) == None,
        Some((slot, sequence)) => {
            &&& 0 <= slot < end
            &&& score(tasks, slot as int, identity, bits) == Some(sequence)
            &&& forall |i: int| 0 <= i < end && #[trigger] score(tasks, i, identity, bits).is_some() ==> {
                let next = score(tasks, i, identity, bits).unwrap();
                sequence < next || sequence == next && slot <= i
            }
        },
    }
}

proof fn advance(tasks: Seq<Task>, slot: usize, identity: Identity, bits: u32,
                 before: Option<(usize, u64)>, after: Option<(usize, u64)>)
    requires
        oldest(tasks, slot as int, identity, bits, before),
        after == match score(tasks, slot as int, identity, bits) {
            Some(sequence) if before.is_none() || sequence < before.unwrap().1 => Some((slot, sequence)),
            _ => before,
        },
    ensures oldest(tasks, slot as int + 1, identity, bits, after),
{
    let current = score(tasks, slot as int, identity, bits);
    match after {
        None => {
            assert(before.is_none() && current.is_none());
            assert forall |i: int| 0 <= i < slot as int + 1 implies
                #[trigger] score(tasks, i, identity, bits) == None by {
                if i != slot { assert(i < slot); }
            }
        },
        Some((winner, sequence)) => {
            assert(0 <= winner < slot as int + 1);
            assert(score(tasks, winner as int, identity, bits) == Some(sequence));
            assert forall |i: int| 0 <= i < slot as int + 1
                && #[trigger] score(tasks, i, identity, bits).is_some() implies {
                    let next = score(tasks, i, identity, bits).unwrap();
                    sequence < next || sequence == next && winner <= i
                } by {
                if winner == slot {
                    if i < slot {
                        assert(before.is_some());
                        let old = before.unwrap();
                        assert(old.1 < score(tasks, i, identity, bits).unwrap()
                               || old.1 == score(tasks, i, identity, bits).unwrap() && old.0 <= i);
                        assert(sequence < old.1);
                    } else {
                        assert(i == slot);
                    }
                } else {
                    assert(after == before);
                    if i == slot {
                        assert(sequence <= current.unwrap());
                    } else {
                        assert(i < slot);
                    }
                }
            }
        },
    }
}

spec fn published(before: Seq<Task>, after: Seq<Task>, winner: Option<(usize, u64)>) -> bool {
    match winner {
        None => after == before,
        Some((slot, _)) => {
            let task = before[slot as int];
            let wait = task.pending.futex.unwrap();
            after == before.update(slot as int, Task {
                pending: Pending {
                    futex: Some(Wait { result: Some(Ok(0)), ..wait }),
                    ..task.pending
                },
                ..task
            })
        },
    }
}

fn wake_twice(tasks: &mut [Task; TASKS], identity: Identity, bits: u32,
              next_identity: Identity, next_bits: u32)
    -> (out: (Option<(usize, u64)>, Option<(usize, u64)>))
    ensures match out {
        (Some((first, _)), Some((second, _))) => first != second,
        _ => true,
    },
{
    let first = wake_one(tasks, identity, bits);
    let ghost after_first = tasks@;
    if let Some((slot, _)) = first {
        assert(score(after_first, slot as int, next_identity, next_bits).is_none());
    }
    let second = wake_one(tasks, next_identity, next_bits);
    (first, second)
}

} // verus!
