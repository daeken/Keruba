//! Bitmap first-fit order, exact mutation, and exhaustion for ext4 allocation.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/ext4/free_search.rs"]
mod production;

use vstd::prelude::*;

macro_rules! checked_function {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
    };
}

macro_rules! checked_scan {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty) [$($contract:tt)*]
        { $($start:tt)* } while [$($condition:tt)*] [$($invariants:tt)*] $body:block
        { $($end:tt)* }) => {
        verus! {
            fn $name($($args)*) -> ($result: $ret) $($contract)* {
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

free_search_source!(checked_function, checked_scan, facts);

verus! {

spec fn occupied(bits: Seq<u8>, block: u32) -> bool {
    bits[(block / 8) as int] & (1u8 << (block % 8)) != 0
}

spec fn occupied_range(bits: Seq<u8>, start: u32, end: u32) -> bool {
    forall |at: u32| start <= at < end ==> #[trigger] occupied(bits, at)
}

spec fn scan_result(bits: Seq<u8>, start: u32, end: u32, result: Option<u32>) -> bool {
    match result {
        Some(at) => start <= at < end && !occupied(bits, at) && occupied_range(bits, start, at),
        None => occupied_range(bits, start, end),
    }
}

spec fn first_in_order(bits: Seq<u8>, blocks: u32, cursor: u32, at: u32) -> bool {
    &&& 2 <= at < blocks
    &&& !occupied(bits, at)
    &&& if cursor <= at {
        occupied_range(bits, cursor, at)
    } else {
        occupied_range(bits, cursor, blocks) && occupied_range(bits, 2, at)
    }
}

spec fn claim_result(before: Seq<u8>, after: Seq<u8>, blocks: u32, cursor: u32,
                       next: u32, result: Option<u32>) -> bool {
    match result {
        Some(at) => {
            let index = (at / 8) as int;
            &&& first_in_order(before, blocks, cursor, at)
            &&& next as int == at as int + 1
            &&& after == before.update(index, before[index] | (1u8 << (at % 8)))
            &&& forall |other: u32| (other as int) < before.len() * 8 ==>
                #[trigger] occupied(after, other) == (other == at || occupied(before, other))
        },
        None => {
            &&& occupied_range(before, 2, blocks)
            &&& after == before
            &&& next == cursor
        },
    }
}

proof fn extend_occupied(bits: Seq<u8>, start: u32, block: u32)
    requires block < u32::MAX, start <= block, occupied_range(bits, start, block),
        occupied(bits, block),
    ensures occupied_range(bits, start, (block + 1) as u32),
{
    assert forall |at: u32| start <= at <= block implies #[trigger] occupied(bits, at) by {
        if at < block {
            assert(occupied(bits, at));
        }
    }
}

proof fn join_occupied(bits: Seq<u8>, start: u32, split: u32, end: u32)
    requires occupied_range(bits, start, split), occupied_range(bits, split, end),
    ensures occupied_range(bits, start, end),
{
    assert forall |at: u32| start <= at < end implies #[trigger] occupied(bits, at) by {
        if at < split {
            assert(occupied_range(bits, start, split));
        } else {
            assert(occupied_range(bits, split, end));
        }
    }
}

proof fn mark_only(before: Seq<u8>, after: Seq<u8>, block: u32)
    requires ((block / 8) as int) < before.len(),
        after == before.update((block / 8) as int, before[(block / 8) as int] | (1u8 << (block % 8))),
    ensures forall |other: u32| (other as int) < before.len() * 8 ==>
        #[trigger] occupied(after, other) == (other == block || occupied(before, other)),
{
    let byte = (block / 8) as int;
    assert forall |other: u32| (other as int) < before.len() * 8 implies
        #[trigger] occupied(after, other) == (other == block || occupied(before, other)) by {
        let other_byte = (other / 8) as int;
        if other_byte == byte {
            let value = before[byte];
            let set = block % 8;
            let test = other % 8;
            assert(((value | (1u8 << set)) & (1u8 << test) != 0)
                == (set == test || value & (1u8 << test) != 0)) by (bit_vector)
                requires set < 8, test < 8;
            assert((other == block) == (set == test));
        }
    }
}

} // verus!
