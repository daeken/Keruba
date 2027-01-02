//! Exact acceptance, fetch extent, and ordinary GPFIFO descriptor fields.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/xavier/gv11b/gpfifo.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_item {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! {
                fn $name($($args)*) -> ($result: $ret) $($contract)* $body
            }
        };
        ($($item:tt)*) => { verus! { $($item)* } };
    }

    gv11b_gpfifo_source!(checked_item);

    verus! {

    spec fn fits(push_va: u32, word_count: usize) -> bool {
        &&& push_va as int % 4 == 0
        &&& 1 <= word_count as int <= 2_097_151
        &&& push_va as int + word_count as int * 4 <= 4_294_967_296
    }

    spec fn entry_valid(push_va: u32, word_count: usize, result: Option<[u32; 2]>) -> bool {
        match result {
            Some(words) => {
                &&& fits(push_va, word_count)
                &&& words@[0] == push_va
                &&& words@[0] as int % 4 == 0
                &&& words@[1] as int == word_count as int * 1024
                &&& words@[1] as int % 1024 == 0
                &&& (words@[1] as int) < 2_147_483_648
            },
            None => !fits(push_va, word_count),
        }
    }

    } // verus!
}
