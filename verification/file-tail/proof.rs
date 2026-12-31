//! Exact selection, edits, and fault classification of linked file-tail reservations.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[macro_use]
#[path = "../../kernel/linux/src/file_tail.rs"]
mod production;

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
    macro_rules! facts {
        ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
    }

    retirement_source!(checked_data, ignored_step);
    file_tail_source!(checked_data, checked_step, facts);

verus! {

spec fn bit_at(word: u64, bit: u32) -> bool {
    ((word >> bit) & 1u64) == 1
}

spec fn selected(word: ReservationWord, bit: u32) -> (bool, bool, bool) {
    (bit_at(word.present, bit), bit_at(word.low, bit), bit_at(word.high, bit))
}

spec fn flags(perm: Perm) -> (bool, bool) {
    match perm {
        Perm::None => (false, false),
        Perm::Read => (true, false),
        Perm::Write => (false, true),
        Perm::Execute => (true, true),
    }
}

spec fn permission(word: ReservationWord, bit: u32) -> Option<Perm> {
    match selected(word, bit) {
        (false, _, _) => None,
        (true, false, false) => Some(Perm::None),
        (true, true, false) => Some(Perm::Read),
        (true, false, true) => Some(Perm::Write),
        (true, true, true) => Some(Perm::Execute),
    }
}

spec fn unchanged_elsewhere(before: ReservationWord, after: ReservationWord, bit: u32) -> bool {
    forall |other: u32| other < 64 && other != bit ==>
        #[trigger] selected(after, other) == selected(before, other)
}

// List the legal accesses independently from the kernel's predicate.
spec fn fault(perm: Option<Perm>, write: bool, execute: bool) -> Option<FileFault> {
    match (perm, write, execute) {
        (None, _, _) => None,
        (Some(Perm::Read | Perm::Write | Perm::Execute), false, false)
        | (Some(Perm::Write), true, false)
        | (Some(Perm::Execute), false, true) => Some(FileFault::BeyondEof),
        _ => Some(FileFault::Permission),
    }
}

proof fn selected_bit(word: u64, bit: u32)
    requires bit < 64,
    ensures (word & (1u64 << bit) != 0) == bit_at(word, bit),
{
    assert((word & (1u64 << bit) != 0) == ((word >> bit) & 1u64 == 1)) by (bit_vector)
        requires bit < 64;
}

spec fn replace_bit(word: u64, bit: u32, new: bool) -> u64 {
    if new { word | (1u64 << bit) } else { word & !(1u64 << bit) }
}

proof fn replacement_selects(word: u64, bit: u32, new: bool)
    requires bit < 64,
    ensures bit_at(replace_bit(word, bit, new), bit) == new,
{
    let after = replace_bit(word, bit, new);
    assert(((after >> bit) & 1u64 == 1) == new) by (bit_vector)
        requires
            bit < 64,
            after == if new { word | (1u64 << bit) } else { word & !(1u64 << bit) },
    ;
}

proof fn replacement_preserves(word: u64, bit: u32, new: bool, other: u32)
    requires bit < 64, other < 64, other != bit,
    ensures bit_at(replace_bit(word, bit, new), other) == bit_at(word, other),
{
    let after = replace_bit(word, bit, new);
    assert(((after >> other) & 1u64) == ((word >> other) & 1u64)) by (bit_vector)
        requires
            bit < 64,
            other < 64,
            other != bit,
            after == if new { word | (1u64 << bit) } else { word & !(1u64 << bit) },
    ;
}

proof fn edit_properties(
    before: ReservationWord,
    after: ReservationWord,
    bit: u32,
    present: bool,
    low: bool,
    high: bool,
)
    requires
        bit < 64,
        after.present == replace_bit(before.present, bit, present),
        after.low == replace_bit(before.low, bit, low),
        after.high == replace_bit(before.high, bit, high),
    ensures
        selected(after, bit) == (present, low, high),
        unchanged_elsewhere(before, after, bit),
{
    replacement_selects(before.present, bit, present);
    replacement_selects(before.low, bit, low);
    replacement_selects(before.high, bit, high);
    assert forall |other: u32| other < 64 && other != bit implies
        #[trigger] selected(after, other) == selected(before, other) by {
        replacement_preserves(before.present, bit, present, other);
        replacement_preserves(before.low, bit, low, other);
        replacement_preserves(before.high, bit, high, other);
    }
}

proof fn masked_replacement(word: u64, bit: u32, new: bool)
    requires bit < 64,
    ensures (word & !(1u64 << bit)) | (if new { 1u64 << bit } else { 0 })
        == replace_bit(word, bit, new),
{
    let mask = 1u64 << bit;
    assert(((word & !mask) | (if new { mask } else { 0 }))
        == (if new { word | mask } else { word & !mask })) by (bit_vector);
}

proof fn set_properties(
    before: ReservationWord,
    after: ReservationWord,
    bit: u32,
    perm: Perm,
    low: u64,
    high: u64,
)
    requires
        bit < 64,
        after.present == before.present | (1u64 << bit),
        after.low == (before.low & !(1u64 << bit)) | low,
        after.high == (before.high & !(1u64 << bit)) | high,
        low == if flags(perm).0 { 1u64 << bit } else { 0 },
        high == if flags(perm).1 { 1u64 << bit } else { 0 },
    ensures
        selected(after, bit) == (true, flags(perm).0, flags(perm).1),
        unchanged_elsewhere(before, after, bit),
        permission(after, bit) == Some(perm),
{
    masked_replacement(before.low, bit, flags(perm).0);
    masked_replacement(before.high, bit, flags(perm).1);
    edit_properties(before, after, bit, true, flags(perm).0, flags(perm).1);
}

proof fn clear_properties(before: ReservationWord, after: ReservationWord, bit: u32)
    requires
        bit < 64,
        after.present == before.present & !(1u64 << bit),
        after.low == before.low & !(1u64 << bit),
        after.high == before.high & !(1u64 << bit),
    ensures
        selected(after, bit) == (false, false, false),
        unchanged_elsewhere(before, after, bit),
        permission(after, bit).is_none(),
{
    edit_properties(before, after, bit, false, false, false);
}

fn reserve_then_fault(
    before: ReservationWord,
    bit: u32,
    perm: Perm,
    write: bool,
    execute: bool,
) -> (out: Option<FileFault>)
    requires bit < 64,
    ensures out == fault(Some(perm), write, execute),
{
    let after = set_word(before, bit, perm);
    classify(get_word(after, bit), write, execute)
}

fn clear_then_fault(
    before: ReservationWord,
    bit: u32,
    write: bool,
    execute: bool,
) -> (out: (Option<FileFault>, bool))
    requires bit < 64,
    ensures out == (None, bit_at(before.present, bit)),
{
    let (after, present) = clear_word(before, bit);
    (classify(get_word(after, bit), write, execute), present)
}

} // verus!
}
