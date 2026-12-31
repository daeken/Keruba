//! Exact classification of the words accepted by the linked x86-64 PTE codec.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[macro_use]
#[path = "../../kernel/linux/src/x86/user_leaf.rs"]
mod user_leaf;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    macro_rules! ignored_step {
        ($($item:tt)*) => {};
    }
    macro_rules! checked_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
        };
    }

    retirement_source!(checked_data, ignored_step);

verus! {

// Independent reference: four strided sets with literal frame-zero words.
// Membership uses distance from the origin, never the decoder's bit extraction.
spec fn origin(perm: Perm) -> int {
    match perm {
        Perm::None => 0x0000_0000_0400_0000,
        Perm::Read => 0x8000_0000_0400_0065,
        Perm::Write => 0x8000_0000_0400_0067,
        Perm::Execute => 0x0000_0000_0400_0065,
    }
}

spec fn leaf_word(frame: usize, perm: Perm) -> int {
    origin(perm) + frame as int * 4096
}

spec fn member(word: u64, perm: Perm) -> bool {
    let distance = word as int - origin(perm);
    0 <= distance < 0x0400_0000 && distance % 4096 == 0
}

spec fn identify(word: u64, perm: Perm) -> Result<Option<(usize, Perm)>, ()> {
    Ok(Some((((word as int - origin(perm)) / 4096) as usize, perm)))
}

spec fn classify(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    if word == 0 { Ok(None) }
    else if member(word, Perm::None) { identify(word, Perm::None) }
    else if member(word, Perm::Read) { identify(word, Perm::Read) }
    else if member(word, Perm::Write) { identify(word, Perm::Write) }
    else if member(word, Perm::Execute) { identify(word, Perm::Execute) }
    else { Err(()) }
}

} // verus!

    user_leaf_source!(checked_data, checked_step);

verus! {

fn decode_after_encode(frame: usize, perm: Perm) -> (out: Result<Option<(usize, Perm)>, ()>)
    requires frame < 16384,
    ensures out == Ok(Some((frame, perm))),
{
    match encode(frame, perm) {
        Some(word) => decode(word),
        None => Err(()),
    }
}

fn encode_after_decode(word: u64) -> (out: Option<u64>)
    ensures out == if word != 0 && classify(word).is_ok() { Some(word) } else { None },
{
    match decode(word) {
        Ok(Some((frame, perm))) => encode(frame, perm),
        _ => None,
    }
}

proof fn unique(frame: usize, perm: Perm, other: usize, other_perm: Perm)
    requires frame < 16384, other < 16384, leaf_word(frame, perm) == leaf_word(other, other_perm),
    ensures frame == other, perm == other_perm,
{
}

proof fn encoded_fields(frame: usize, perm: Perm)
    requires frame < 16384,
    ensures
        // Bits 12 through 62 contain the physical page number and no other bits.
        leaf_word(frame, perm) / 4096 % 0x0008_0000_0000_0000 == 0x4000 + frame as int,
        leaf_word(frame, perm) % 4096 == match perm {
            Perm::None => 0int,
            Perm::Read | Perm::Execute => 0x65int,
            Perm::Write => 0x67int,
        },
        leaf_word(frame, perm) / 0x8000_0000_0000_0000 == match perm {
            Perm::None | Perm::Execute => 0int,
            Perm::Read | Perm::Write => 1int,
        },
{
}

} // verus!
}
