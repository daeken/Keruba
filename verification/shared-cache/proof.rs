//! Address selection in both shared banks and loader input exclusion for the file cache.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/shared_cache_geometry.rs"]
mod production;

#[macro_use]
#[path = "../../kernel/linux/src/anonymous_geometry.rs"]
mod anonymous;

macro_rules! checked_data {
    ($($item:tt)*) => { verus! { $($item)* } };
}
macro_rules! checked_step {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ty:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($result: $ty) $($contract)* $body }
    };
}

mod checked {
    use vstd::prelude::*;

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

mod small {
    use vstd::prelude::*;

    anonymous_window_source!(checked_data, checked_step);

    verus! {

    spec fn address_spec(index: usize) -> Option<usize> {
        if index < 512 {
            Some((0x43e0_0000 + index as int * 4096) as usize)
        } else {
            None
        }
    }

    proof fn configuration()
        ensures
            PAGE == 4096, PAGES == 512,
            START == 0x43e0_0000, END == 0x4400_0000,
            START as int % 0x20_0000 == 0,
            END as int - START as int == 0x20_0000,
    {}

    proof fn exact_admission(index: usize)
        ensures address_spec(index).is_some() <==> index < 512,
    {}

    proof fn page_bounds(index: usize, addr: usize)
        requires address_spec(index) == Some(addr),
        ensures
            addr as int % 4096 == 0,
            0x43e0_0000 <= addr,
            addr as int + 4096 <= 0x4400_0000,
    {}

    proof fn unique_pages(index: usize, other: usize, addr: usize, other_addr: usize)
        requires address_spec(index) == Some(addr), address_spec(other) == Some(other_addr),
        ensures
            (addr == other_addr) <==> (index == other),
            index < other ==> addr as int + 4096 <= other_addr,
    {}

    proof fn all_bytes_outside_other_banks(index: usize, addr: usize, byte: int,
                                          image_end: usize, pool_start: usize, inputs_start: usize)
        requires
            address_spec(index) == Some(addr),
            addr <= byte < addr as int + 4096,
            image_end <= START, END <= pool_start, pool_start <= inputs_start,
        ensures
            image_end <= byte, byte < pool_start, byte < inputs_start,
            // On q35 the corresponding physical byte is below the private bank.
            0x03e0_0000 <= byte - 0x4000_0000 < 0x0400_0000,
    {
        configuration();
        page_bounds(index, addr);
    }

    } // verus!
}
