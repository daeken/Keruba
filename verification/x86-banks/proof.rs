//! Exact x86-64 PTE words for the q35 private and immutable text banks.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[macro_use]
#[path = "../../kernel/linux/src/x86/user_leaf.rs"]
mod user_leaf;
#[macro_use]
#[path = "../../kernel/linux/src/x86/banks.rs"]
mod banks;
#[macro_use]
#[path = "../../kernel/linux/src/x86/text_leaf.rs"]
mod text_leaf;

use retirement::Perm;

mod checked {
    use vstd::arithmetic::div_mod::lemma_fundamental_div_mod;
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    macro_rules! ignored_step {
        ($($item:tt)*) => {};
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

    retirement_source!(checked_data, ignored_step);

    mod user_leaf {
        use super::{Perm, classify, leaf_word};
        use vstd::prelude::*;
        user_leaf_source!(checked_data, checked_step);
    }

    mod banks {
        use super::{Perm, address_at_most_word, bank_bounds, bank_location, bank_start,
                    classified_offset, located_bank, private_classify, private_word, user_leaf};
        use user_leaf::{BASE, FRAME_COUNT, PAGE_BYTES};
        use vstd::prelude::*;
        x86_banks_source!(checked_data, checked_step, checked_facts);
    }

    mod text_leaf {
        use super::{Perm, text_word, user_leaf};
        use vstd::prelude::*;
        x86_text_leaf_source!(checked_data, checked_step);
    }

verus! {

// The first bank's reference is the same four disjoint strided intervals
// used by the standalone linked x86 leaf proof.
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

proof fn classified_offset(word: u64, offset: usize, perm: Perm)
    requires classify(word) == Ok(Some((offset, perm))),
    ensures offset < 16384, leaf_word(offset, perm) == word,
{
    lemma_fundamental_div_mod(word as int - origin(perm), 4096);
}

proof fn round_trip_primary(offset: usize, perm: Perm, word: u64)
    requires offset < 16384, leaf_word(offset, perm) == word,
    ensures classify(word) == Ok(Some((offset, perm))),
{}

const BANKS: usize = if cfg!(feature = "bootstrap") { 31 }
    else if cfg!(feature = "server-root") { 4 }
    else { 2 };

spec fn bank_start(bank: usize) -> Option<u64> {
    if bank == 0 { Some(0x0400_0000) }
    else if bank == 1 { Some(0x0a00_0000) }
    else if BANKS >= 4 && bank == 2 { Some(0x15c0_0000) }
    else if BANKS >= 4 && bank == 3 { Some(0x19c0_0000) }
    else if BANKS == 31 && 4 <= bank < 15 {
        Some((0x5000_0000 + (bank as int - 4) * 0x0400_0000) as u64)
    } else if BANKS == 31 && 15 <= bank < 31 {
        Some((0x1_0000_0000 + (bank as int - 15) * 0x0400_0000) as u64)
    } else { None }
}

spec fn bank_location(pa: u64) -> Option<(usize, u64)> {
    if 0x0400_0000 <= pa < 0x0800_0000 { Some((0, 0x0400_0000)) }
    else if 0x0a00_0000 <= pa < 0x0e00_0000 { Some((1, 0x0a00_0000)) }
    else if BANKS >= 4 && 0x15c0_0000 <= pa < 0x19c0_0000 { Some((2, 0x15c0_0000)) }
    else if BANKS >= 4 && 0x19c0_0000 <= pa < 0x1dc0_0000 { Some((3, 0x19c0_0000)) }
    else if BANKS == 31 && 0x5000_0000 <= pa < 0x7c00_0000 {
        let offset = (pa as int - 0x5000_0000) / 0x0400_0000;
        Some(((4 + offset) as usize, (0x5000_0000 + offset * 0x0400_0000) as u64))
    } else if BANKS == 31 && 0x1_0000_0000 <= pa < 0x1_4000_0000 {
        let offset = (pa as int - 0x1_0000_0000) / 0x0400_0000;
        Some(((15 + offset) as usize, (0x1_0000_0000 + offset * 0x0400_0000) as u64))
    } else { None }
}

proof fn bank_bounds(bank: usize, base: u64)
    requires bank_start(bank) == Some(base),
    ensures bank < BANKS, 0x0400_0000 <= base <= 0x1_3c00_0000,
            base % 4096 == 0,
            bank >= 4 ==> 0x5000_0000 <= base && base as int + 0x0400_0000 <= 0x7c00_0000
                || 0x1_0000_0000 <= base && base as int + 0x0400_0000 <= 0x1_4000_0000,
{}

proof fn located_bank(pa: u64, bank: usize, base: u64)
    requires bank_location(pa) == Some((bank, base)),
    ensures bank_start(bank) == Some(base), bank < BANKS,
            0x0400_0000 <= base <= pa < base as int + 0x0400_0000,
{
    lemma_fundamental_div_mod(pa as int - 0x5000_0000, 0x0400_0000);
    lemma_fundamental_div_mod(pa as int - 0x1_0000_0000, 0x0400_0000);
}

spec fn attributes(perm: Perm) -> int {
    origin(perm) - 0x0400_0000
}

spec fn private_word(frame: usize, perm: Perm) -> Option<u64> {
    match bank_start((frame as int / 16384) as usize) {
        Some(base) => Some((base as int + (frame as int % 16384) * 4096 + attributes(perm)) as u64),
        None => None,
    }
}

spec fn physical(word: u64) -> u64 {
    word & 0x000f_ffff_ffff_f000u64
}

spec fn private_classify(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    if word == 0 { Ok(None) }
    else if let Some((bank, base)) = bank_location(physical(word)) {
        let adjusted = (word as int - (base as int - 0x0400_0000)) as u64;
        match classify(adjusted) {
            Ok(Some((offset, perm))) => Ok(Some(((bank as int * 16384 + offset as int) as usize, perm))),
            _ => Err(()),
        }
    } else { Err(()) }
}

proof fn address_at_most_word(word: u64)
    ensures physical(word) <= word,
{
    assert(word & 0x000f_ffff_ffff_f000u64 <= word) by (bit_vector);
}

proof fn descriptor_address(word: u64, pa: u64, flags: u64)
    requires pa < 0x1_4000_0000, pa % 4096 == 0, word == (pa + flags) as u64,
             flags == 0 || flags == 0x8000_0000_0000_0065
                || flags == 0x8000_0000_0000_0067 || flags == 0x65,
    ensures physical(word) == pa,
{
    assert(word & 0x000f_ffff_ffff_f000u64 == pa) by (bit_vector)
        requires pa < 0x1_4000_0000u64, pa % 4096u64 == 0,
            word == (pa + flags) as u64,
            flags == 0 || flags == 0x8000_0000_0000_0065
                || flags == 0x8000_0000_0000_0067 || flags == 0x65;
}

proof fn private_admission(frame: usize, perm: Perm)
    ensures private_word(frame, perm).is_some() == ((frame as int) < BANKS as int * 16384),
{}

proof fn private_round_trip(frame: usize, perm: Perm, word: u64)
    requires private_word(frame, perm) == Some(word),
    ensures private_classify(word) == Ok(Some((frame, perm))),
            private_word(frame, Perm::None) == Some(physical(word)),
            physical(word) % 4096 == 0,
            frame >= 65536 ==> 0x5000_0000 <= physical(word) < 0x7c00_0000
                || 0x1_0000_0000 <= physical(word) < 0x1_4000_0000,
{
    let bank = (frame as int / 16384) as usize;
    let offset = (frame as int % 16384) as usize;
    let base = bank_start(bank).unwrap();
    let pa = (base as int + offset as int * 4096) as u64;
    bank_bounds(bank, base);
    descriptor_address(word, pa, attributes(perm) as u64);
    assert(bank_location(pa) == Some((bank, base)));
    let adjusted = (word as int - (base as int - 0x0400_0000)) as u64;
    round_trip_primary(offset, perm, adjusted);
    lemma_fundamental_div_mod(frame as int, 16384);
}

proof fn unique_private(frame: usize, perm: Perm, other: usize, other_perm: Perm, word: u64)
    requires private_word(frame, perm) == Some(word), private_word(other, other_perm) == Some(word),
    ensures frame == other, perm == other_perm,
{
    private_round_trip(frame, perm, word);
    private_round_trip(other, other_perm, word);
}

proof fn exact_private_words(word: u64)
    ensures match private_classify(word) {
        Ok(None) => word == 0,
        Ok(Some((frame, perm))) => private_word(frame, perm) == Some(word),
        Err(()) => forall|frame: usize, perm: Perm| #[trigger] private_word(frame, perm) != Some(word),
    },
{
    match private_classify(word) {
        Ok(Some((frame, perm))) => {
            let (bank, base) = bank_location(physical(word)).unwrap();
            address_at_most_word(word);
            let adjusted = (word as int - (base as int - 0x0400_0000)) as u64;
            let (offset, _) = classify(adjusted).unwrap().unwrap();
            classified_offset(adjusted, offset, perm);
            assert(frame as int == bank as int * 16384 + offset as int);
            located_bank(physical(word), bank, base);
        },
        Err(()) => {
            assert forall|frame: usize, perm: Perm| #[trigger] private_word(frame, perm) == Some(word)
                implies false by {
                private_round_trip(frame, perm, word);
            }
        },
        _ => {},
    }
}

spec fn text_address(frame: usize) -> int {
    if frame < 3584 { 0x1f00_0000 + frame as int * 4096 }
    else { 0x0800_0000 + (frame as int - 3584) * 4096 }
}

spec fn text_word(frame: usize, perm: Perm) -> Option<u64> {
    if frame < 4095 && perm != Perm::Write {
        Some((text_address(frame) + attributes(perm)) as u64)
    } else { None }
}

proof fn text_fields(frame: usize, perm: Perm, word: u64)
    requires text_word(frame, perm) == Some(word),
    ensures
        physical(word) as int == text_address(frame),
        if frame < 3584 { 0x1f00_0000 <= physical(word) < 0x1fe0_0000 }
        else { 0x0800_0000 <= physical(word) < 0x081f_f000 },
        bank_location(physical(word)).is_none(),
        perm != Perm::Write, word & 2u64 == 0,
{
    let pa = text_address(frame) as u64;
    let flags = attributes(perm) as u64;
    descriptor_address(word, pa, flags);
    assert(word & 2u64 == 0) by (bit_vector)
        requires pa % 4096u64 == 0, word == (pa + flags) as u64,
            flags == 0 || flags == 0x8000_0000_0000_0065 || flags == 0x65;
}

proof fn unique_text(frame: usize, perm: Perm, other: usize, other_perm: Perm, word: u64)
    requires text_word(frame, perm) == Some(word), text_word(other, other_perm) == Some(word),
    ensures frame == other, perm == other_perm,
{
    text_fields(frame, perm, word);
    text_fields(other, other_perm, word);
}

} // verus!
}
