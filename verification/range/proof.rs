//! Checked user-range acceptance and complete page enumeration.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/range.rs"]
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
                $(#[$attr])* fn $name($($args)*) -> ($result : $ret)
                    $($contracts)*
                    $body
            }
        };
    }

    range_source!(checked_data, checked_step);

    verus! {

    spec fn page_floor(addr: int) -> int {
        (addr / PAGE_SIZE as int) * PAGE_SIZE as int
    }

    spec fn expected_plan(addr: usize, len: usize) -> Plan {
        if len == 0 {
            Plan::Empty
        } else if addr as int + len as int > LIMIT as int {
            Plan::Invalid
        } else {
            Plan::Pages(Walk {
                next: page_floor(addr as int) as usize,
                end: (addr as int + len as int) as usize,
            })
        }
    }

    spec fn valid_walk(walk: Walk) -> bool {
        &&& 0 < walk.end <= LIMIT
        &&& walk.next <= LIMIT
        &&& walk.next as int % PAGE_SIZE as int == 0
    }

    /// The real transition runs until the first page at or beyond the end.
    /// Track the page stride and derive the exact iteration count, even when
    /// the original start or the end lies inside a page.
    fn exhaust(addr: usize, len: usize) -> (count: usize)
        requires
            len > 0,
            addr as int + len as int <= LIMIT as int,
        ensures
            count > 0,
            count as int == ((addr as int + len as int + PAGE_SIZE as int - 1)
                / PAGE_SIZE as int) - (addr as int / PAGE_SIZE as int),
    {
        let Plan::Pages(mut walk) = plan(addr, len) else {
            return 0;
        };
        let mut seen = 0;
        while walk.next < walk.end
            invariant
                valid_walk(walk),
                walk.end as int == addr as int + len as int,
                walk.next as int == page_floor(addr as int) + seen as int * PAGE_SIZE as int,
                (walk.next as int) < walk.end as int + PAGE_SIZE as int,
                page_floor(addr as int) <= (addr as int) < page_floor(addr as int) + PAGE_SIZE as int,
            decreases LIMIT as int - walk.next as int,
        {
            let before = walk.next;
            let Some((page, next)) = next_page(walk) else {
                return 0;
            };
            assert(page == before);
            walk = next;
            seen += 1;
        }
        seen
    }

    /// The positions of that walk are exactly the aligned page bases whose
    /// half-open pages intersect the original byte extent.
    proof fn coverage(start: int, end: int, base: int)
        requires 0 <= start < end <= LIMIT as int,
        ensures
            (0 <= base
                && base % PAGE_SIZE as int == 0
                && base < end
                && start < base + PAGE_SIZE as int)
            <==>
            ({
                let index = (base - page_floor(start)) / PAGE_SIZE as int;
                0 <= index < (end + PAGE_SIZE as int - 1) / PAGE_SIZE as int
                    - start / PAGE_SIZE as int
                && base == page_floor(start) + index * PAGE_SIZE as int
            }),
    {
        if 0 <= base && base % PAGE_SIZE as int == 0
            && base < end && start < base + PAGE_SIZE as int
        {
            let index = (base - page_floor(start)) / PAGE_SIZE as int;
            assert(0 <= index < (end + PAGE_SIZE as int - 1) / PAGE_SIZE as int
                - start / PAGE_SIZE as int);
            assert(base == page_floor(start) + index * PAGE_SIZE as int);
        }
    }

    } // verus!
}
