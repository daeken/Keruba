//! Bounded cursor induction and exact completion for the production CE2 ring.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/xavier/gv11b/cursor.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    macro_rules! checked_methods {
        (impl $ty:ident {
            $($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] $body:block)*
        }) => {
            verus! { impl $ty {
                $(fn $name($($args)*) -> ($out: $ret) $($contract)* $body)*
            } }
        };
    }

    gv11b_cursor_source!(checked_data, checked_methods);

    verus! {

    spec fn release(seed: u32, slot: u32) -> u32 {
        seed ^ (slot << 1)
    }

    spec fn previous(index: u32) -> u32 {
        if index == 0 { (ENTRIES - 1) as u32 } else { (index - 1) as u32 }
    }

    spec fn valid(c: Cursor, seed: u32) -> bool {
        &&& c.index < ENTRIES
        &&& ((c.index == 0 && c.fence == 0) || c.fence == release(seed, previous(c.index)))
    }

    spec fn observation(old: Cursor, next: Cursor, sample: [u32; 3]) -> Option<bool> {
        if sample@[0] == next.index && sample@[1] == next.index && sample@[2] == next.fence {
            Some(true)
        } else if (sample@[0] == old.index || sample@[0] == next.index)
            && sample@[1] == next.index
            && (sample@[2] == old.fence || sample@[2] == next.fence) {
            Some(false)
        } else {
            None
        }
    }

    fn initial(seed: u32) -> (out: Cursor)
        ensures valid(out, seed),
    {
        Cursor::start()
    }

    fn advance(c: Cursor, seed: u32) -> (out: Cursor)
        requires valid(c, seed), seed & 1u32 == 1,
        ensures
            valid(out, seed),
            out.index as int == if c.index == ENTRIES - 1 { 0int } else { c.index as int + 1 },
            out.fence != 0, out.fence != c.fence,
    {
        let next = c.next(seed);
        let slot = c.index;
        let ghost prior = previous(slot);
        assert(prior < ENTRIES && slot != prior);
        assert(seed ^ (slot << 1u32) != 0u32) by (bit_vector)
            requires seed & 1u32 == 1;
        assert(seed ^ (slot << 1u32) != seed ^ (prior << 1u32)) by (bit_vector)
            requires slot < 0x8000_0000u32, prior < 0x8000_0000u32, slot != prior;
        next
    }

    } // verus!
}
