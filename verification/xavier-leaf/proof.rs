//! Exact classification of the words accepted by the linked Xavier codec.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[macro_use]
#[path = "../../kernel/linux/src/user_leaf.rs"]
mod user_leaf;
#[macro_use]
#[path = "../../kernel/linux/src/xavier/bias.rs"]
mod bias;
#[macro_use]
#[path = "../../kernel/linux/src/xavier/user_leaf.rs"]
mod xavier_leaf;

// Resolve the ordinary Rust expansion alongside the checked expansion below.
extern crate self as keruba_linux;
use retirement::Perm;
mod xavier {
    pub mod layout {
        pub use crate::bias::BIAS;
    }
}

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { ::vstd::prelude::verus! { $($item)* } };
    }

    macro_rules! checked_step {
        ($name:ident => $value:expr) => {
            ::vstd::prelude::verus! {
                impl Record {
                    const $name: Self = $value;
                }
            }
        };
        ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contracts:tt)*] $body:block) => {
            ::vstd::prelude::verus! { $(#[$attr])* fn $name($($args)*) -> ($out: $ret) $($contracts)* $body }
        };
    }

    retirement_source!(checked_data, checked_step);
    include!("../retirement/leaf.rs");

    mod xavier {
        use super::{self as virt, Perm};
        use vstd::arithmetic::div_mod::lemma_fundamental_div_mod;
        use vstd::prelude::*;

        xavier_bias_source!(checked_data);
        xavier_user_leaf_source!(checked_data, checked_step, profile_facts);

verus! {

proof fn geometry_matches_profile()
    ensures BASE == 0x8400_0000, FRAME_COUNT == 16384, PAGE_BYTES == 4096,
{
}

spec fn xavier_address(frame: usize) -> Option<u64> {
    if frame < 16384 {
        Some((0x8400_0000 + frame as int * 4096) as u64)
    } else {
        None
    }
}

// Four independent strided sets, one for each software permission.
spec fn xavier_origin(perm: Perm) -> int {
    match perm {
        Perm::None => 0x0000_0000_8400_0000,
        Perm::Read => 0x0060_0000_8400_0fc3,
        Perm::Write => 0x0060_0000_8400_0f43,
        Perm::Execute => 0x0020_0000_8400_0fc3,
    }
}

spec fn xavier_word(frame: usize, perm: Perm) -> int {
    xavier_origin(perm) + frame as int * 4096
}

spec fn xavier_member(word: u64, perm: Perm) -> bool {
    let delta = word as int - xavier_origin(perm);
    0 <= delta < 0x0400_0000 && delta % 4096 == 0
}

spec fn xavier_identified(word: u64, perm: Perm) -> Result<Option<(usize, Perm)>, ()> {
    Ok(Some((((word as int - xavier_origin(perm)) / 4096) as usize, perm)))
}

spec fn xavier_classify(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    if word == 0 { Ok(None) }
    else if xavier_member(word, Perm::None) { xavier_identified(word, Perm::None) }
    else if xavier_member(word, Perm::Read) { xavier_identified(word, Perm::Read) }
    else if xavier_member(word, Perm::Write) { xavier_identified(word, Perm::Write) }
    else if xavier_member(word, Perm::Execute) { xavier_identified(word, Perm::Execute) }
    else { Err(()) }
}

proof fn translated_classification(word: u64, raw: u64)
    requires 0x4000_0000 < word, raw as int == word as int - 0x4000_0000,
    ensures xavier_classify(word) == virt::classify(raw),
{
}

proof fn xavier_encoding_fields(word: u64, frame: usize, perm: Perm)
    requires frame < 16384, word as int == xavier_word(frame, perm),
    ensures
        xavier_address(frame) == Some(word & 0x0000_ffff_ffff_f000u64),
        0x8400_0000 <= word & 0x0000_ffff_ffff_f000u64 < 0x8800_0000,
{
    let pa = xavier_address(frame).unwrap();
    let flags = (xavier_origin(perm) - 0x8400_0000) as u64;
    assert(word & 0x0000_ffff_ffff_f000u64 == pa) by (bit_vector)
        requires 0x8400_0000u64 <= pa < 0x8800_0000u64, pa % 4096u64 == 0,
                 word == (pa + flags) as u64,
                 flags == 0 || flags == 0x0060_0000_0000_0fc3
                    || flags == 0x0060_0000_0000_0f43 || flags == 0x0020_0000_0000_0fc3;
}

proof fn xavier_canonical(word: u64, frame: usize, perm: Perm)
    requires xavier_classify(word) == Ok(Some((frame, perm))),
    ensures frame < 16384, word as int == xavier_word(frame, perm),
{
    lemma_fundamental_div_mod(word as int - xavier_origin(perm), 4096);
}

fn round_trip(frame: usize, perm: Perm) -> (out: Result<Option<(usize, Perm)>, ()>)
    requires frame < 16384,
    ensures out == Ok(Some((frame, perm))),
{
    match encode(frame, perm) {
        Some(word) => decode(word),
        None => Err(()),
    }
}

fn exact_readback(word: u64) -> (ok: bool)
    ensures ok,
{
    match decode(word) {
        Ok(None) => word == 0,
        Ok(Some((frame, perm))) => {
            proof {
                xavier_canonical(word, frame, perm);
                xavier_encoding_fields(word, frame, perm);
            }
            word != 0 && encode(frame, perm) == Some(word)
                && address(frame) == Some(word & 0x0000_ffff_ffff_f000u64)
        },
        Err(()) => word != 0,
    }
}

proof fn unique(frame: usize, perm: Perm, other: usize, other_perm: Perm)
    requires frame < 16384, other < 16384, xavier_word(frame, perm) == xavier_word(other, other_perm),
    ensures frame == other, perm == other_perm,
{
}

} // verus!
    }
}
