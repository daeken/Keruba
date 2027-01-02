//! Byte-accurate extent selection in the process heap.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/vm/heap.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    macro_rules! checked_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
        };
    }

    heap_source!(checked_data, checked_step);

    verus! {
    #[cfg(keruba_xavier)]
    spec fn main_limit() -> usize { 167_772_160 }

    #[cfg(not(keruba_xavier))]
    spec fn main_limit() -> usize { 134_217_728 }

    spec fn page_ceiling(addr: int) -> int {
        ((addr + 4095) / 4096) * 4096
    }

    spec fn rounded(start: usize, len: usize, out: Result<usize, i32>) -> bool {
        let end = page_ceiling(start as int + len as int);
        if start as int % 4096 != 0 || len == 0 {
            out == Err(22i32)
        } else if end > usize::MAX as int {
            out == Err(12i32)
        } else {
            out == Ok(end as usize)
        }
    }

    spec fn covered(floor: usize, top: usize, start: usize, bytes: usize) -> bool {
        &&& 65536 <= floor <= start < top <= main_limit()
        &&& floor as int % 4096 == 0
        &&& start as int % 4096 == 0
        &&& bytes > 0
        &&& bytes as int % 4096 == 0
        &&& start as int + bytes as int <= page_ceiling(top as int)
    }

    proof fn every_page_begins_in_the_heap(floor: usize, top: usize, start: usize, bytes: usize,
                                           at: usize)
        requires covered(floor, top, start, bytes),
                 at as int % 4096 == 0,
                 start <= at < start as int + bytes as int,
        ensures floor <= at < top,
                at as int + 4096 <= page_ceiling(top as int) <= main_limit(),
    {}

    proof fn composition(floor: usize, top: usize, addr: usize, len: usize, end: usize)
        requires rounded(addr, len, Ok(end)),
                 covered(floor, top, addr, (end - addr) as usize),
        ensures floor <= addr < addr as int + len as int <= end as int <= page_ceiling(top as int),
                end as int - 4096 < addr as int + len as int,
                end as int - 4096 < top as int,
                end as int % 4096 == 0,
    {}
    } // verus!
}
