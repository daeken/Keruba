//! Linked contracts for Linux LP64 UDP message addressing and batch progress.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/socket/datagram/batch.rs"]
mod production;

use vstd::prelude::*;

macro_rules! checked_item {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($out: $ret) $($contract)* $body }
    };
    ($($items:item)*) => { verus! { $($items)* } };
}

macro_rules! checked_scan {
    ($vis:vis fn $name:ident <$op:ident : $bound:ident> ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] { $($init:tt)* }
        while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($finish:tt)* }) => {
        verus! {
            fn $name<$op: $bound>($($args)*) -> ($out: $ret) $($contract)* {
                $($init)*
                while $($condition)* $($invariants)* $body
                $($finish)*
            }
        }
    };
}

macro_rules! checked_facts {
    (snapshot $name:ident, $send:ident) => {
        let $name = ::vstd::prelude::verus_exec_expr!(Ghost::<Seq<Call>>($send.calls()));
    };
    ($($tokens:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($tokens)* } } };
}

datagram_batch_source!(checked_item, checked_scan, checked_facts);

verus! {

type Call = (usize, Result<()>);

spec fn address_result(base: usize, index: usize, out: Result<(usize, usize)>) -> bool {
    let header = base as int + index as int * 64;
    let length = header + 56;
    if length <= usize::MAX as int {
        match out {
            Ok((address, result)) => address as int == header && result as int == length,
            Err(_) => false,
        }
    } else {
        out == Err(14)
    }
}

spec fn batch_count(requested: usize) -> int {
    let vlen = (requested as u32) as int;
    if vlen < 1024 { vlen } else { 1024 }
}

spec fn successful_prefix(calls: Seq<Call>, count: int) -> bool {
    forall|i: int| 0 <= i < count ==> {
        let call = #[trigger] calls[i];
        call.0 as int == i && call.1.is_ok()
    }
}

proof fn append_successful_call(calls: Seq<Call>, index: usize, outcome: Result<()>)
    requires calls.len() == index, successful_prefix(calls, index as int), outcome.is_ok(),
    ensures successful_prefix(calls.push((index, outcome)), index as int + 1),
{
    let next = calls.push((index, outcome));
    assert forall|i: int| 0 <= i <= index implies {
        let call = #[trigger] next[i];
        call.0 as int == i && call.1.is_ok()
    } by {
        if i < index {
            assert(next[i] == calls[i]);
        }
    }
}

spec fn batch_result(count: int, calls: Seq<Call>, out: Result<usize>) -> bool {
    match out {
        Err(error) => count > 0 && calls.len() == 1 && calls[0] == (0, Err(error)),
        Ok(done) => {
            &&& done <= count
            &&& successful_prefix(calls, done as int)
            &&& if done == count {
                calls.len() == done
            } else {
                &&& 0 < done
                &&& calls.len() == done + 1
                &&& calls[done as int].0 == done
                &&& calls[done as int].1.is_err()
            }
        },
    }
}

// One application of the caller's UDP operation. Its result is arbitrary.
trait SendOne {
    spec fn calls(&self) -> Seq<Call>;

    fn send_one(&mut self, index: usize) -> (out: Result<()>)
        ensures final(self).calls() == old(self).calls().push((index, out));
}

// A verified witness for the callback contract with any supplied outcomes.
struct RecordedSend<'a> {
    outcomes: &'a [Result<()>],
    trace: Ghost<Seq<Call>>,
}

impl<'a> SendOne for RecordedSend<'a> {
    spec fn calls(&self) -> Seq<Call> { self.trace@ }

    fn send_one(&mut self, index: usize) -> (out: Result<()>) {
        let out = if index < self.outcomes.len() { self.outcomes[index] } else { Ok(()) };
        self.trace = Ghost(self.trace@.push((index, out)));
        out
    }
}

} // verus!
