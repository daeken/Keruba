//! Verify the executable wake step on the task fields it observes.
#![no_std]
#![allow(dead_code)]
use vstd::prelude::*;

#[macro_use]
#[path = "../../kernel/linux/src/futex/enrollment.rs"]
mod registration;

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

macro_rules! checked_data {
    ($name:ident { $($field:ident: $ty:ty,)* }) => {
        verus! {
            #[derive(Clone, Copy)]
            struct $name { $($field: $ty,)* }
        }
    };
}

wait_source!(checked_data, checked_step);
wake_source!(checked_step, checked_scan, facts);

verus! {

#[cfg(not(server_root))]
const TASKS: usize = 16;
#[cfg(server_root)]
const TASKS: usize = 32;

// Tokens stand for the equality classes of the production identities.
type Identity = u64;

const AGAIN: i32 = 11;
const RETRY: i32 = -1;
const TIMEOUT: i32 = 110;

spec fn capped(a: u64, b: u64) -> u64 {
    if a as int + b as int >= u64::MAX as int {
        u64::MAX
    } else {
        (a as int + b as int) as u64
    }
}

spec fn expired(d: Option<Deadline>, now: Clock) -> bool {
    match d {
        None => false,
        Some(bound) => bound.nanos as int <= now.monotonic as int
            + if bound.realtime { now.offset as int } else { 0int },
    }
}

spec fn at_time(wait: Wait, now: Clock) -> Wait {
    if wait.result.is_some() || !expired(wait.deadline, now) {
        wait
    } else {
        Wait { result: Some(Err(TIMEOUT)), ..wait }
    }
}

spec fn deadline_for(request: Request, now: Clock) -> Option<Deadline> {
    match request.timeout {
        None => None,
        Some(value) => Some(Deadline {
            nanos: if request.absolute { value } else { capped(value, now.monotonic) },
            realtime: request.realtime,
        }),
    }
}

spec fn enrollment(last: u64, request: Request, observed: u32, now: Clock)
    -> (Option<Wait>, u64, Result<usize, i32>)
{
    let end = deadline_for(request, now);
    if observed != request.expected || last == u64::MAX {
        (None, last, Err(AGAIN))
    } else if expired(end, now) {
        (None, last, Err(TIMEOUT))
    } else {
        let next = (last + 1) as u64;
        (Some(Wait {
            identity: request.identity,
            bits: request.bits,
            sequence: next,
            deadline: end,
            restartable: !(request.timeout.is_some() && !request.absolute),
            result: None,
        }), next, Err(RETRY))
    }
}

spec fn resumed(wait: Wait, now: Clock) -> (Option<Wait>, Result<usize, i32>) {
    match wait.result {
        Some(status) => (None, status),
        None => if expired(wait.deadline, now) {
            (None, Err(TIMEOUT))
        } else {
            (Some(wait), Err(RETRY))
        },
    }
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

// Two successful enrollments sharing one counter never acquire the same
// sequence, even if all their other fields and clock samples are equal.
fn enroll_twice(last: &mut u64, first: Request, second: Request, observed: u32, now: Clock)
    -> (out: (Option<Wait>, Option<Wait>))
    ensures
        out.0.is_some() && out.1.is_some() ==> out.0.unwrap().sequence < out.1.unwrap().sequence,
        out.1.is_some() ==> out.1.unwrap().sequence == *final(last),
        *final(last) >= *old(last),
{
    let mut a = None;
    let mut b = None;
    let _ = enroll(&mut a, last, first, observed, now);
    let _ = enroll(&mut b, last, second, observed, now);
    (a, b)
}

// Once a wake has selected a task, even an arbitrarily later clock
// observation returns that success and consumes the enrollment.
fn consume_winner(tasks: &mut [Task; TASKS], identity: Identity, bits: u32, later: Clock)
    -> (out: Option<Result<usize, i32>>)
    ensures out.is_some() ==> out == Some(Ok(0)),
{
    let winner = wake_one(tasks, identity, bits);
    if let Some((slot, _)) = winner {
        let mut wait = tasks[slot].pending.futex;
        let done = resume(&mut wait, later);
        assert(wait.is_none());
        tasks[slot].pending.futex = wait;
        Some(done)
    } else {
        None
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
