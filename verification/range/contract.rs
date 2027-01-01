// Shared specifications for the arithmetic and whole-copy checks.
verus! {

    spec fn page_floor(addr: int) -> int {
        (addr / PAGE_SIZE as int) * PAGE_SIZE as int
    }

    spec fn valid_span(start: int, end: int) -> bool {
        &&& 0 <= start < end <= LIMIT as int
        &&& (end <= LOW_END as int || HIGH_START as int <= start)
    }

    spec fn user_page(page: usize) -> bool {
        &&& page < LIMIT
        &&& page as int % PAGE_SIZE as int == 0
        &&& (page < LOW_END || HIGH_START <= page)
    }

    spec fn expected_plan(addr: usize, len: usize) -> Plan {
        if len == 0 {
            Plan::Empty
        } else if !valid_span(addr as int, addr as int + len as int) {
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
        &&& if walk.end <= LOW_END { walk.next <= LOW_END } else { HIGH_START <= walk.next }
    }

} // verus!
