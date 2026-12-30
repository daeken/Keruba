// Shared specifications for the arithmetic and whole-copy checks.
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

} // verus!
