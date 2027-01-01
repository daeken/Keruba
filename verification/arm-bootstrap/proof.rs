//! Checked AArch64 descriptor words in the 27 supplemental bootstrap banks.
#![no_std]
#![allow(dead_code, unused_macros)]

#[macro_use]
#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[macro_use]
#[path = "../../kernel/linux/src/user_leaf.rs"]
mod user_leaf;
#[macro_use]
#[path = "../../kernel/linux/src/arm_bootstrap_leaf.rs"]
mod arm_bootstrap_leaf;

mod checked {
    use vstd::arithmetic::div_mod::lemma_fundamental_div_mod;
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    macro_rules! checked_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contracts:tt)*] $body:block) => {
            verus! { $vis fn $name($($args)*) -> ($out: $ret) $($contracts)* $body }
        };
    }
    macro_rules! checked_facts {
        ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
    }
    macro_rules! ignored_step {
        ($($item:tt)*) => {};
    }

    retirement_source!(checked_data, ignored_step);

    mod user_leaf {
        use super::{Perm, classify, leaf_word, primary_frame_bound, primary_tag_matches};
        use vstd::prelude::*;
        user_leaf_source!(checked_data, checked_step, checked_facts);
    }
    use user_leaf::{BASE, FRAME_COUNT, PAGE_BYTES};

    arm_bootstrap_leaf_source!(checked_data, checked_step, checked_facts);

verus! {

// The production primary codec is verified against the four permission words
// below. The high reference is one independent strided extent per permission.
spec fn origin(p: Perm) -> int {
    match p {
        Perm::None => 0x4400_0000,
        Perm::Read => 0x0060_0000_4400_0fc3,
        Perm::Write => 0x0060_0000_4400_0f43,
        Perm::Execute => 0x0020_0000_4400_0fc3,
    }
}

spec fn leaf_word(frame: usize, p: Perm) -> int {
    origin(p) + frame as int * 4096
}

spec fn member(word: u64, p: Perm) -> bool {
    let delta = word as int - origin(p);
    0 <= delta < 0x0400_0000 && delta % 4096 == 0
}

spec fn identified(word: u64, p: Perm) -> Result<Option<(usize, Perm)>, ()> {
    Ok(Some((((word as int - origin(p)) / 4096) as usize, p)))
}

spec fn classify(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    if word == 0 { Ok(None) }
    else if member(word, Perm::None) { identified(word, Perm::None) }
    else if member(word, Perm::Read) { identified(word, Perm::Read) }
    else if member(word, Perm::Write) { identified(word, Perm::Write) }
    else if member(word, Perm::Execute) { identified(word, Perm::Execute) }
    else { Err(()) }
}

proof fn primary_frame_bound(word: u64, frame: u64)
    requires frame as int == word as int / 4096 % 16384,
    ensures 0 <= frame < 16384, frame as int * 4096 <= word as int,
{
    use vstd::arithmetic::div_mod::lemma_fundamental_div_mod;
    lemma_fundamental_div_mod(word as int, 4096);
    lemma_fundamental_div_mod(word as int / 4096, 16384);
}

proof fn primary_tag_matches_mode(word: u64, frame: u64, tag: u64, p: Perm)
    requires frame as int == word as int / 4096 % 16384,
             tag as int == word as int - frame as int * 4096,
    ensures
        (tag as int == origin(p)) == member(word, p),
        member(word, p) ==> identified(word, p) == Ok(Some((frame as usize, p))),
{
    use vstd::arithmetic::div_mod::lemma_fundamental_div_mod;
    primary_frame_bound(word, frame);
    if member(word, p) {
        let delta = word as int - origin(p);
        lemma_fundamental_div_mod(delta, 4096);
        assert(origin(p) / 4096 % 16384 == 0);
        assert(word as int / 4096 == origin(p) / 4096 + delta / 4096);
        assert(frame as int == delta / 4096);
    }
}

proof fn primary_tag_matches(word: u64, frame: u64, tag: u64)
    requires frame as int == word as int / 4096 % 16384,
             tag as int == word as int - frame as int * 4096,
    ensures
        (tag as int == origin(Perm::None)) == member(word, Perm::None),
        (tag as int == origin(Perm::Read)) == member(word, Perm::Read),
        (tag as int == origin(Perm::Write)) == member(word, Perm::Write),
        (tag as int == origin(Perm::Execute)) == member(word, Perm::Execute),
        forall|p: Perm| #[trigger] member(word, p) ==>
            identified(word, p) == Ok(Some((frame as usize, p))),
{
    primary_tag_matches_mode(word, frame, tag, Perm::None);
    primary_tag_matches_mode(word, frame, tag, Perm::Read);
    primary_tag_matches_mode(word, frame, tag, Perm::Write);
    primary_tag_matches_mode(word, frame, tag, Perm::Execute);
    assert forall|p: Perm| #[trigger] member(word, p) implies
        identified(word, p) == Ok(Some((frame as usize, p))) by {
        primary_tag_matches_mode(word, frame, tag, p);
    }
}


spec fn attributes(perm: Perm) -> int {
    origin(perm) - 0x4400_0000
}

spec fn extra_origin(perm: Perm) -> int {
    0x9000_0000 + attributes(perm)
}

spec fn extra_word(frame: usize, perm: Perm) -> Option<u64> {
    if 65536 <= frame < 507904 {
        Some((extra_origin(perm) + (frame as int - 65536) * 4096) as u64)
    } else {
        None
    }
}

spec fn extra_member(word: u64, perm: Perm) -> bool {
    let distance = word as int - extra_origin(perm);
    0 <= distance < 0x6c00_0000 && distance % 4096 == 0
}

spec fn extra_index(word: u64, perm: Perm) -> usize {
    (65536 + (word as int - extra_origin(perm)) / 4096) as usize
}

spec fn physical(word: u64) -> u64 {
    word & 0x0000_ffff_ffff_f000u64
}

spec fn extra_classify(word: u64) -> Option<Result<(usize, Perm), ()>> {
    if !(0x9000_0000 <= physical(word) < 0xfc00_0000) { None }
    else if extra_member(word, Perm::None) { Some(Ok((extra_index(word, Perm::None), Perm::None))) }
    else if extra_member(word, Perm::Read) { Some(Ok((extra_index(word, Perm::Read), Perm::Read))) }
    else if extra_member(word, Perm::Write) { Some(Ok((extra_index(word, Perm::Write), Perm::Write))) }
    else if extra_member(word, Perm::Execute) { Some(Ok((extra_index(word, Perm::Execute), Perm::Execute))) }
    else { Some(Err(())) }
}

proof fn split_frame(offset: usize, index: u64)
    requires offset < 442368, index as int == offset as int / 16384,
    ensures index < 27,
            offset as int == index as int * 16384 + offset as int % 16384,
{
    lemma_fundamental_div_mod(offset as int, 16384);
}

proof fn physical_bounds(word: u64, pa: u64, bank: u64)
    requires pa == physical(word), 0x9000_0000 <= pa < 0xfc00_0000,
             bank as int == pa as int / 0x0400_0000 * 0x0400_0000,
    ensures pa <= word, 0x9000_0000 <= bank <= pa < bank as int + 0x0400_0000,
            (bank as int - 0x9000_0000) % 4096 == 0,
{
    assert(word & 0x0000_ffff_ffff_f000u64 <= word) by (bit_vector);
    lemma_fundamental_div_mod(pa as int, 0x0400_0000);
}

proof fn descriptor_address(word: u64, pa: u64, perm: Perm)
    requires pa < 0x1_0000_0000, pa % 4096 == 0,
             word as int == pa as int + attributes(perm),
    ensures physical(word) == pa,
{
    let flags = attributes(perm) as u64;
    assert(word & 0x0000_ffff_ffff_f000u64 == pa) by (bit_vector)
        requires pa < 0x1_0000_0000u64, pa % 4096u64 == 0,
                 word == (pa + flags) as u64,
                 flags == 0 || flags == 0x0060_0000_0000_0fc3
                    || flags == 0x0060_0000_0000_0f43 || flags == 0x0020_0000_0000_0fc3;
}

proof fn translated_member(word: u64, pa: u64, bank: u64, shifted: u64, perm: Perm)
    requires pa == physical(word), 0x9000_0000 <= pa < 0xfc00_0000,
             bank as int == pa as int / 0x0400_0000 * 0x0400_0000,
             shifted as int == word as int - (bank as int - 0x4400_0000),
    ensures extra_member(word, perm) == member(shifted, perm),
            member(shifted, perm) ==> extra_index(word, perm) as int ==
                65536 + (bank as int - 0x9000_0000) / 4096
                    + (shifted as int - origin(perm)) / 4096,
{
    physical_bounds(word, pa, bank);
    if extra_member(word, perm) {
        let address = (word as int - attributes(perm)) as u64;
        descriptor_address(word, address, perm);
    }
    if member(shifted, perm) {
        let address = (bank as int + shifted as int - origin(perm)) as u64;
        descriptor_address(word, address, perm);
        lemma_fundamental_div_mod(bank as int - 0x9000_0000, 4096);
    }
}

proof fn translated_classify(word: u64, pa: u64, bank: u64, shifted: u64)
    requires pa == physical(word), 0x9000_0000 <= pa < 0xfc00_0000,
             bank as int == pa as int / 0x0400_0000 * 0x0400_0000,
             shifted as int == word as int - (bank as int - 0x4400_0000),
    ensures extra_classify(word) == Some(match classify(shifted) {
        Ok(Some((slot, perm))) => Ok(((65536 + (bank as int - 0x9000_0000) / 4096 + slot as int) as usize, perm)),
        _ => Err(()),
    }),
    match classify(shifted) {
        Ok(Some((slot, _))) => slot < 16384,
        _ => true,
    },
{
    physical_bounds(word, pa, bank);
    translated_member(word, pa, bank, shifted, Perm::None);
    translated_member(word, pa, bank, shifted, Perm::Read);
    translated_member(word, pa, bank, shifted, Perm::Write);
    translated_member(word, pa, bank, shifted, Perm::Execute);
    assert(shifted > 0);
}

proof fn extra_round_trip(frame: usize, perm: Perm, word: u64)
    requires extra_word(frame, perm) == Some(word),
    ensures extra_classify(word) == Some(Ok((frame, perm))),
            extra_word(frame, Perm::None) == Some(physical(word)),
            physical(word) % 4096 == 0,
            0x9000_0000 <= physical(word) < 0xfc00_0000,
{
    descriptor_address(word, extra_word(frame, Perm::None).unwrap(), perm);
    assert(extra_member(word, perm));
}

proof fn extra_canonical(word: u64)
    ensures match extra_classify(word) {
        Some(Ok((frame, perm))) => extra_word(frame, perm) == Some(word),
        _ => forall |frame: usize, perm: Perm| #[trigger] extra_word(frame, perm) != Some(word),
    },
{
    match extra_classify(word) {
        Some(Ok((frame, perm))) => {
            assert(extra_member(word, perm));
            lemma_fundamental_div_mod(word as int - extra_origin(perm), 4096);
        },
        _ => {
            assert forall |frame: usize, perm: Perm| #[trigger] extra_word(frame, perm) == Some(word)
                implies false by { extra_round_trip(frame, perm, word); }
        },
    }
}

proof fn unique_extra(frame: usize, perm: Perm, other: usize, other_perm: Perm, word: u64)
    requires extra_word(frame, perm) == Some(word), extra_word(other, other_perm) == Some(word),
    ensures frame == other, perm == other_perm,
{
    extra_round_trip(frame, perm, word);
    extra_round_trip(other, other_perm, word);
}

} // verus!
}
