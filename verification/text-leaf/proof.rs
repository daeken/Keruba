//! Exact descriptor words for the linked immutable Arm text encoder.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[macro_use]
#[path = "../../kernel/linux/src/text_leaf.rs"]
mod text_leaf;

use retirement::Perm;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    macro_rules! ignored_step {
        ($($item:tt)*) => {};
    }
    macro_rules! checked_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ty:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name($($args)*) -> ($result: $ty) $($contract)* $body }
        };
    }

    retirement_source!(checked_data, ignored_step);
    text_leaf_source!(checked_data, checked_step);

    verus! {

    // Independent reference intervals, with the literal first word for
    // each permitted mode. The excluded page starts at 0x5fff_f000.
    spec fn origin(perm: Perm) -> Option<int> {
        match perm {
            Perm::None => Some(0x0000_0000_5f00_0000),
            Perm::Read => Some(0x0060_0000_5f00_0fc3),
            Perm::Write => None,
            Perm::Execute => Some(0x0020_0000_5f00_0fc3),
        }
    }

    spec fn encode_spec(index: usize, perm: Perm) -> Option<u64> {
        match origin(perm) {
            Some(base) if index < 4095 => Some((base + index as int * 4096) as u64),
            _ => None,
        }
    }

    spec fn recover(word: u64, perm: Perm) -> Option<(usize, Perm)> {
        match origin(perm) {
            Some(base) => {
                let distance = word as int - base;
                if 0 <= distance < 0x00ff_f000 && distance % 4096 == 0 {
                    Some(((distance / 4096) as usize, perm))
                } else { None }
            },
            None => None,
        }
    }

    spec fn decode(word: u64) -> Option<(usize, Perm)> {
        if let Some(pair) = recover(word, Perm::None) { Some(pair) }
        else if let Some(pair) = recover(word, Perm::Read) { Some(pair) }
        else { recover(word, Perm::Execute) }
    }

    // The ARM physical page address is bits 12 through 47 of the word.
    spec fn physical(word: u64) -> int {
        (word as int / 4096 % 0x10_0000_0000) * 4096
    }

    proof fn configuration()
        ensures START == 0x5f00_0000, FRAMES == 4095,
                START as int + FRAMES as int * 4096 == 0x5fff_f000,
    {}

    proof fn rejection(index: usize, perm: Perm)
        ensures encode_spec(index, perm).is_none() <==> (index >= 4095 || perm == Perm::Write),
    {}

    proof fn encoded_bounds(index: usize, perm: Perm, word: u64)
        requires encode_spec(index, perm) == Some(word),
        ensures
            physical(word) == 0x5f00_0000 + index as int * 4096,
            0x5f00_0000 <= physical(word),
            physical(word) + 4096 <= 0x5fff_f000,
            word != 0,
    {}

    proof fn decode_after_encode(index: usize, perm: Perm, word: u64)
        requires encode_spec(index, perm) == Some(word),
        ensures decode(word) == Some((index, perm)),
    {}

    proof fn exact_words_only(word: u64)
        ensures
            match decode(word) {
                Some((index, perm)) => encode_spec(index, perm) == Some(word),
                None => forall|index: usize, perm: Perm|
                    #[trigger] encode_spec(index, perm) != Some(word),
            },
    {
        if decode(word).is_none() {
            assert forall|index: usize, perm: Perm|
                #[trigger] encode_spec(index, perm) == Some(word) implies false by {
                decode_after_encode(index, perm, word);
            }
        }
    }

    proof fn unique(index: usize, perm: Perm, other: usize, other_perm: Perm, word: u64)
        requires encode_spec(index, perm) == Some(word), encode_spec(other, other_perm) == Some(word),
        ensures index == other, perm == other_perm,
    {
        decode_after_encode(index, perm, word);
        decode_after_encode(other, other_perm, word);
    }

    } // verus!
}
