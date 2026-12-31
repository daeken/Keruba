//! Exact address selection and loader input exclusion for the Arm file cache.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/shared_cache_geometry.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    macro_rules! checked_step {
        ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ty:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name($($args)*) -> ($result: $ty) $($contract)* $body }
        };
    }

    shared_cache_source!(checked_data, checked_step);

    verus! {

    spec fn address_spec(index: usize, include_extra: bool) -> Option<usize> {
        if index < 4096 {
            Some((0x4e00_0000 + index as int * 4096) as usize)
        } else if include_extra && index < 11_776 {
            Some((0x4820_0000 + (index as int - 4096) * 4096) as usize)
        } else {
            None
        }
    }

    spec fn in_extent(start: int, end: int, byte: int) -> bool {
        start <= byte < end
    }

    spec fn disjoint(start: usize, end: usize) -> bool {
        end <= start || end <= 0x4820_0000 || 0x4a00_0000 <= start
    }

    proof fn configuration()
        ensures
            PAGE == 4096,
            BASE_START == 0x4e00_0000, BASE_PAGES == 4096, BASE_END == 0x4f00_0000,
            EXTRA_START == 0x4820_0000, EXTRA_PAGES == 7680, EXTRA_END == 0x4a00_0000,
            EXTRA_END <= BASE_START,
    {}

    proof fn exact_admission(index: usize, include_extra: bool)
        ensures address_spec(index, include_extra).is_some()
            <==> index < (if include_extra { 11_776usize } else { 4096usize }),
    {}

    proof fn page_bounds(index: usize, include_extra: bool, addr: usize)
        requires address_spec(index, include_extra) == Some(addr),
        ensures
            addr as int % 4096 == 0,
            if index < 4096 {
                0x4e00_0000 <= addr && addr as int + 4096 <= 0x4f00_0000
            } else {
                include_extra && 0x4820_0000 <= addr && addr as int + 4096 <= 0x4a00_0000
            },
    {}

    proof fn unique_pages(index: usize, other: usize, extra: bool, other_extra: bool,
                          addr: usize, other_addr: usize)
        requires address_spec(index, extra) == Some(addr),
                 address_spec(other, other_extra) == Some(other_addr),
        ensures
            if index == other {
                addr == other_addr
            } else {
                addr as int + 4096 <= other_addr || other_addr as int + 4096 <= addr
            },
    {}

    proof fn overlap_has_a_common_byte(start: usize, end: usize)
        ensures disjoint(start, end) <==> !(exists|byte: int|
            #[trigger] in_extent(start as int, end as int, byte)
                && in_extent(0x4820_0000, 0x4a00_0000, byte)),
    {
        if !disjoint(start, end) {
            let byte = if start < 0x4820_0000 { 0x4820_0000 } else { start as int };
            assert(in_extent(start as int, end as int, byte));
            assert(in_extent(0x4820_0000, 0x4a00_0000, byte));
        }
    }

    proof fn optional_page_excludes_loader_inputs(index: usize, addr: usize, byte: int,
        dtb_start: usize, dtb_end: usize, initrd_start: usize, initrd_end: usize)
        requires
            index >= 4096, address_spec(index, true) == Some(addr),
            disjoint(dtb_start, dtb_end), disjoint(initrd_start, initrd_end),
            in_extent(addr as int, addr as int + 4096, byte),
        ensures
            !in_extent(dtb_start as int, dtb_end as int, byte),
            !in_extent(initrd_start as int, initrd_end as int, byte),
    {
        page_bounds(index, true, addr);
    }

    } // verus!
}
