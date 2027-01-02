//! Checked I420 slot offsets and monotone software copy intervals.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/xavier/hd60/window.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($vis:vis const $name:ident: $ty:ty = $value:expr;)*) => {
            verus! { $(const $name: $ty = $value;)* }
        };
    }

    macro_rules! checked_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! {
                fn $name($($args)*) -> ($result: $ret) $($contract)* $body
            }
        };
    }

    hd60_window_source!(checked_data, checked_step);

    verus! {

    spec fn frame_bytes(bytes: usize) -> bool {
        bytes == 1_382_400 || bytes == 3_110_400
    }

    spec fn slot_valid(index: usize, bytes: usize, result: Option<(usize, usize)>) -> bool {
        match result {
            Some((offset, words)) => {
                &&& index < 4
                &&& frame_bytes(bytes)
                &&& offset as int * 8 == index as int * 0x466000
                &&& (offset as int * 8) % 4096 == 0
                &&& words > 0
                &&& words as int * 8 == bytes as int
                &&& (offset as int + words as int) * 8 <= (index as int + 1) * 0x466000
                &&& (index as int + 1) * 0x466000 <= VIDEO_BYTES as int
                &&& VIDEO_BYTES as int == 4 * 0x466000
                &&& DMA_BYTES as int == VIDEO_BYTES as int + 4 * 8 * 8192
            },
            None => index >= 4 || !frame_bytes(bytes),
        }
    }

    spec fn interval_valid(previous: u64, current: u64, end: u64, result: Option<u64>) -> bool {
        match result {
            Some(elapsed) => {
                &&& previous <= current <= end
                &&& elapsed as int == end as int - previous as int
                &&& elapsed < 40_000_000
            },
            None => current < previous || end < current || end as int - previous as int >= 40_000_000,
        }
    }

    fn disjoint_slots(first: usize, first_bytes: usize, second: usize, second_bytes: usize)
        -> (both: Option<((usize, usize), (usize, usize))>)
        requires first < second,
        ensures
            match both {
                Some(((first_offset, first_words), (second_offset, second_words))) => {
                    &&& (first_offset as int + first_words as int) * 8 <= second_offset as int * 8
                    &&& (second_offset as int + second_words as int) * 8 <= VIDEO_BYTES as int
                },
                None => second >= 4 || !frame_bytes(first_bytes) || !frame_bytes(second_bytes),
            },
    {
        let Some(left) = slot(first, first_bytes) else {
            return None;
        };
        let Some(right) = slot(second, second_bytes) else {
            return None;
        };
        Some((left, right))
    }

    fn accepted_copy(previous: u64, current: u64, end: u64)
        -> (result: Option<u64>)
        ensures interval_valid(previous, current, end, result),
    {
        if elapsed(previous, current, current).is_none() {
            return None;
        }
        elapsed(previous, current, end)
    }

    } // verus!
}
