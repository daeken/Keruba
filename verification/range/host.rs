//! Boundary checks for the exact executable page iterator.
#[path = "../../kernel/linux/src/range.rs"]
mod range;

use range::{HIGH_START, LIMIT, LOW_END, PAGE_SIZE, Plan, next_page, plan};

#[test]
fn arithmetic_matches_a_wide_integer_oracle_at_boundaries() {
    let addresses = [
        0,
        1,
        PAGE_SIZE - 1,
        PAGE_SIZE,
        PAGE_SIZE + 1,
        LOW_END - 1,
        LOW_END,
        LOW_END + 1,
        HIGH_START - 1,
        HIGH_START,
        HIGH_START + 1,
        LIMIT - PAGE_SIZE,
        LIMIT - 1,
        LIMIT,
        LIMIT + 1,
        usize::MAX - 1,
        usize::MAX,
    ];
    let lengths = [
        0,
        1,
        2,
        PAGE_SIZE - 1,
        PAGE_SIZE,
        PAGE_SIZE + 1,
        HIGH_START - LOW_END,
        HIGH_START - LOW_END + 2,
        LIMIT,
        LIMIT + 1,
        usize::MAX,
    ];
    for addr in addresses {
        for len in lengths {
            let end = addr as u128 + len as u128;
            let in_user_segment =
                end <= LOW_END as u128 || (HIGH_START <= addr && end <= LIMIT as u128);
            let actual = plan(addr, len);
            if len == 0 {
                assert_eq!(actual, Plan::Empty);
            } else if !in_user_segment {
                assert_eq!(actual, Plan::Invalid);
            } else {
                let Plan::Pages(mut cursor) = actual else {
                    panic!("accepted byte range has no cursor");
                };
                let first = addr - addr % PAGE_SIZE;
                let end = usize::try_from(end).unwrap();
                let expected = (first..end).step_by(PAGE_SIZE);
                for page in expected {
                    let (actual, next) = next_page(cursor).expect("missing overlapping page");
                    assert_eq!(actual, page);
                    assert!(actual + PAGE_SIZE > addr);
                    assert!(actual < end);
                    cursor = next;
                }
                assert_eq!(next_page(cursor), None);
            }
        }
    }
}

fn check_complete_segment(start: usize, end: usize) {
    let Plan::Pages(mut cursor) = plan(start, end - start) else {
        panic!("a complete user segment was refused");
    };
    for address in (start..end).step_by(PAGE_SIZE) {
        let (page, next) = next_page(cursor).unwrap();
        assert_eq!(page, address);
        cursor = next;
    }
    assert_eq!(next_page(cursor), None);
}

#[test]
fn each_complete_user_segment_ends_at_its_exact_last_page() {
    check_complete_segment(0, LOW_END);
    if HIGH_START < LIMIT {
        check_complete_segment(HIGH_START, LIMIT);
    }
}

#[cfg(any(feature = "bootstrap", keruba_runtime))]
#[test]
fn excluded_gap_rejects_every_overlap_and_preserves_both_adjacent_pages() {
    assert_eq!(LOW_END, 1 << 30);
    assert_eq!(HIGH_START, 4 << 30);
    assert_eq!(LIMIT, if cfg!(keruba_runtime) { 68 } else { 8 } << 30);

    for (addr, len) in [
        (LOW_END - 1, 2),
        (LOW_END - 1, HIGH_START - LOW_END + 2),
        (LOW_END, 1),
        (LOW_END + PAGE_SIZE, PAGE_SIZE),
        (HIGH_START - 1, 1),
        (HIGH_START - 1, 2),
        (LIMIT - 1, 2),
        (LIMIT, 1),
        (HIGH_START, usize::MAX),
    ] {
        assert_eq!(plan(addr, len), Plan::Invalid, "{addr:#x} + {len:#x}");
    }

    for (addr, page) in [
        (LOW_END - 1, LOW_END - PAGE_SIZE),
        (HIGH_START, HIGH_START),
        (LIMIT - 1, LIMIT - PAGE_SIZE),
    ] {
        let Plan::Pages(walk) = plan(addr, 1) else {
            panic!("one permitted byte at {addr:#x} was refused");
        };
        let (observed, tail) = next_page(walk).unwrap();
        assert_eq!(observed, page);
        assert_eq!(next_page(tail), None);
    }
    for addr in [LOW_END, HIGH_START - 1, LIMIT, usize::MAX] {
        assert_eq!(plan(addr, 0), Plan::Empty);
    }
}
