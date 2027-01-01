//! Geometric admission of boot inputs for the fixed AArch64 Linux image.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/geometry.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { ::vstd::prelude::verus! { $($item)* } };
    }

    macro_rules! checked_step {
        ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block) => {
            ::vstd::prelude::verus! {
                fn $name($($args)*) -> ($result : $ret)
                    $($contracts)*
                    $body
            }
        };
    }

    geometry_source!(checked_data, checked_step);

    verus! {

    spec fn first_page(addr: int) -> int {
        addr / PAGE as int
    }

    spec fn exclusive_page(addr: int) -> int {
        (addr + PAGE as int - 1) / PAGE as int
    }

    spec fn ram_ok(input: Candidate) -> bool {
        input.ram_start == RAM_START && input.ram_size as int == RAM_END as int - RAM_START as int
    }

    spec fn image_ok(input: Candidate) -> bool {
        let limit = if input.low_shared { IMAGE_END as int - 2 * 1024 * 1024 } else { IMAGE_END as int };
        &&& IMAGE_START < input.image_end <= limit
        &&& input.image_end as int % PAGE as int == 0
    }

    spec fn dtb_ok(addr: usize, len: usize) -> bool {
        &&& INPUTS_START <= addr
        &&& addr as int % 8 == 0
        &&& 40 <= len <= MAX_DTB
        &&& addr as int + len as int <= INPUTS_END as int
    }

    spec fn archive_ok(archive: Extent) -> bool {
        &&& INPUTS_START <= archive.start < archive.end <= INPUTS_END
        &&& archive.start as int % PAGE as int == 0
        &&& archive.end as int - archive.start as int <= MAX_ARCHIVE as int
    }

    spec fn input_pages_disjoint(input: Candidate, archive: Extent) -> bool {
        let dtb_end = input.dtb as int + input.dtb_len as int;
        ||| exclusive_page(dtb_end) <= first_page(archive.start as int)
        ||| exclusive_page(archive.end as int) <= first_page(input.dtb as int)
    }

    spec fn acceptance(input: Candidate) -> Result<Accepted, Error> {
        if !ram_ok(input) {
            Err(Error::Ram)
        } else if !image_ok(input) {
            Err(Error::Image)
        } else if !dtb_ok(input.dtb, input.dtb_len) {
            Err(Error::Dtb)
        } else {
            let pool = Extent { start: POOL_START, end: POOL_END };
            match input.archive {
                None => Ok(Accepted { pool, archive: Extent { start: 0, end: 0 } }),
                Some(archive) => {
                    if !archive_ok(archive) {
                        Err(Error::Initrd)
                    } else if !input_pages_disjoint(input, archive) {
                        Err(Error::Conflict)
                    } else {
                        Ok(Accepted { pool, archive })
                    }
                },
            }
        }
    }

    spec fn reserved_geometry(input: Candidate, plan: Accepted) -> bool {
        let dtb_end = input.dtb as int + input.dtb_len as int;
        &&& ram_ok(input)
        &&& image_ok(input)
        &&& dtb_ok(input.dtb, input.dtb_len)
        &&& plan.pool.start == POOL_START
        &&& plan.pool.end == POOL_END
        &&& plan.pool.end as int - plan.pool.start as int == 64 * 1024 * 1024
        &&& plan.pool.start as int % PAGE as int == 0
        &&& plan.pool.end as int % PAGE as int == 0
        &&& RAM_START <= IMAGE_START < input.image_end <= plan.pool.start < plan.pool.end <= RAM_END
        &&& exclusive_page(input.image_end as int) <= first_page(plan.pool.start as int)
        &&& input.low_shared ==> {
            &&& exclusive_page(input.image_end as int) <= first_page(LOW_SHARED_START as int)
            &&& LOW_SHARED_START as int + 512 * PAGE as int == plan.pool.start as int
            &&& LOW_SHARED_START as int % 0x20_0000 == 0
        }
        &&& exclusive_page(plan.pool.end as int) <= first_page(input.dtb as int)
        &&& exclusive_page(dtb_end) <= first_page(RAM_END as int)
        &&& match input.archive {
            None => plan.archive == Extent { start: 0, end: 0 },
            Some(archive) => {
                &&& archive_ok(archive)
                &&& input_pages_disjoint(input, archive)
                &&& plan.archive == archive
                &&& exclusive_page(plan.pool.end as int) <= first_page(archive.start as int)
                &&& exclusive_page(archive.end as int) <= first_page(RAM_END as int)
            },
        }
    }

    } // verus!
}
