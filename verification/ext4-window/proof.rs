//! Exact byte slices and the initialized EOF prefix for one ext4 logical page.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/ext4/range/window.rs"]
mod production;

const BLOCK_BYTES: u64 = 4096;

mod checked {
    use core::ops::Range;
    use vstd::prelude::*;

    macro_rules! checked_item {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
    };
    ($($item:tt)*) => { verus! { $($item)* } };
}

    ext4_window_source!(checked_item);

    verus! {

    spec fn edit_result(offset: u64, len: usize, limit: u64, result: Option<Range<u64>>) -> bool {
        match result {
            Some(bytes) => {
                &&& bytes.start <= bytes.end <= limit
                &&& bytes.end as int - bytes.start as int == len as int
                &&& bytes.start == if len == 0 { 0u64 } else { offset }
            },
            None => len != 0 && offset as int + len as int > limit as int,
        }
    }

    spec fn page_base(logical: u32) -> int {
        logical as int * 4096
    }

    spec fn preserve_byte(logical: u32, prefix: u64, initialized: bool, index: int) -> bool {
        initialized && page_base(logical) + index < prefix as int
    }

    spec fn left(a: int, b: int) -> int {
        if a > b { a } else { b }
    }

    spec fn right(a: int, b: int) -> int {
        if a < b { a } else { b }
    }

    spec fn window_result(logical: u32, edit: &Range<u64>, result: Option<CopyWindow>) -> bool {
        let page = page_base(logical);
        let lo = left(page, edit.start as int);
        let hi = right(page + 4096, edit.end as int);
        match result {
            Some(copy) => {
                &&& lo < hi
                &&& copy.destination.start < copy.destination.end <= 4096
                &&& copy.source.start < copy.source.end
                &&& copy.source.end as int <= edit.end as int - edit.start as int
                &&& page + copy.destination.start as int == lo
                &&& page + copy.destination.end as int == hi
                &&& edit.start as int + copy.source.start as int == lo
                &&& edit.start as int + copy.source.end as int == hi
                &&& copy.destination.end as int - copy.destination.start as int
                    == copy.source.end as int - copy.source.start as int
            },
            None => hi <= lo,
        }
    }

    spec fn in_intersection(logical: u32, edit: &Range<u64>, address: int) -> bool {
        &&& page_base(logical) <= address < page_base(logical) + 4096
        &&& edit.start as int <= address < edit.end as int
    }

    spec fn copied_pair(copy: &CopyWindow, destination: int, source: int) -> bool {
        &&& copy.destination.start as int <= destination < copy.destination.end as int
        &&& copy.source.start as int <= source < copy.source.end as int
        &&& destination - copy.destination.start as int == source - copy.source.start as int
    }

    proof fn exact_byte_correspondence(logical: u32, edit: &Range<u64>, copy: CopyWindow,
                                      destination: int, source: int)
        requires window_result(logical, edit, Some(copy)),
        ensures copied_pair(&copy, destination, source) == (
            in_intersection(logical, edit, page_base(logical) + destination)
            && page_base(logical) + destination == edit.start as int + source
        ),
    {}

    proof fn empty_window_has_no_intersecting_byte(logical: u32, edit: &Range<u64>, address: int)
        requires window_result(logical, edit, None),
        ensures !in_intersection(logical, edit, address),
    {}

    } // verus!
} // checked
