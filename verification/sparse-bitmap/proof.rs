//! Exact page selection and edits in the linked anonymous bitmap.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/sparse/bitmap.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($item:item) => {
            verus! { $item }
        };
    }

    macro_rules! checked_step {
        ($vis:vis fn $name:ident [$($params:tt)*]($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name<$($params)*>($($args)*) -> ($out: $ret) $($contract)* $body }
        };
    }

    macro_rules! facts {
        (remember $name:ident, $array:ident) => {
            let $name = ::vstd::prelude::verus_exec_expr!(Ghost::<Seq<u64>>($array@));
        };
        ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
    }

    sparse_bitmap_source!(checked_data, checked_step, facts);

    verus! {

    spec fn arena(words: usize, start: usize, end: usize) -> bool {
        start < end && end as int - start as int == words as int * 64 * PAGE_BYTES as int
    }

    spec fn in_arena(va: usize, start: usize, end: usize) -> bool {
        start <= va < end
    }

    spec fn page(va: usize, start: usize) -> int {
        (va as int - start as int) / PAGE_BYTES as int
    }

    proof fn address_in_bounds(va: usize, words: usize, start: usize, end: usize)
        requires arena(words, start, end), in_arena(va, start, end),
        ensures
            0 <= page(va, start) < words as int * 64,
            0 <= page(va, start) / 64 < words,
            page(va, start) == (page(va, start) / 64) * 64 + page(va, start) % 64,
            start as int + page(va, start) * PAGE_BYTES as int <= (va as int)
                < start as int + (page(va, start) + 1) * PAGE_BYTES as int,
    {}

    spec fn selected(word: u64, bit: u32) -> bool {
        ((word >> bit) & 1u64) == 1
    }

    spec fn occupied(bitmap: Seq<u64>, page: int) -> bool {
        selected(bitmap[page / 64], (page % 64) as u32)
    }

    spec fn edited(before: Seq<u64>, after: Seq<u64>, index: int, set: bool) -> bool {
        &&& before.len() == after.len()
        &&& occupied(after, index) == set
        &&& forall |i: int| 0 <= i < 64 * before.len() && i != index
            ==> #[trigger] occupied(after, i) == occupied(before, i)
    }

    proof fn masked_read(word: u64, bit: u32)
        requires bit < 64,
        ensures ((word & (1u64 << bit)) != 0) == selected(word, bit),
    {
        assert(((word & (1u64 << bit)) != 0) == ((word >> bit) & 1u64 == 1))
            by (bit_vector) requires bit < 64;
    }

    spec fn replacement(word: u64, bit: u32, set: bool) -> u64 {
        if set { word | (1u64 << bit) } else { word & !(1u64 << bit) }
    }

    proof fn sets_selected_bit(word: u64, bit: u32, set: bool)
        requires bit < 64,
        ensures selected(replacement(word, bit, set), bit) == set,
    {
        let after = replacement(word, bit, set);
        assert((((after >> bit) & 1u64) == 1) == set) by (bit_vector)
            requires
                bit < 64,
                after == if set { word | (1u64 << bit) } else { word & !(1u64 << bit) },
        ;
    }

    proof fn preserves_other_bit(word: u64, bit: u32, set: bool, other: u32)
        requires bit < 64, other < 64, other != bit,
        ensures selected(replacement(word, bit, set), other) == selected(word, other),
    {
        let after = replacement(word, bit, set);
        assert(((after >> other) & 1u64) == ((word >> other) & 1u64)) by (bit_vector)
            requires
                bit < 64,
                other < 64,
                other != bit,
                after == if set { word | (1u64 << bit) } else { word & !(1u64 << bit) },
        ;
    }

    proof fn isolated_edit(before: Seq<u64>, after: Seq<u64>, index: int, set: bool)
        requires
            0 <= index < 64 * before.len(),
            after == before.update(index / 64, replacement(before[index / 64], (index % 64) as u32, set)),
        ensures edited(before, after, index, set),
    {
        let word = index / 64;
        let bit = (index % 64) as u32;
        sets_selected_bit(before[word], bit, set);
        assert forall |other: int| 0 <= other < 64 * before.len() && other != index implies
            #[trigger] occupied(after, other) == occupied(before, other) by {
            if other / 64 == word {
                assert(other % 64 != index % 64);
                preserves_other_bit(before[word], bit, set, (other % 64) as u32);
            }
        }
    }

    }
}
