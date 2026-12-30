//! Boundary checks for the exact executable page iterator.
#[path = "../../kernel/linux/src/range.rs"]
mod range;

use range::{LIMIT, PAGE_SIZE, Plan, next_page, plan};

#[test]
fn arithmetic_matches_a_wide_integer_oracle_at_boundaries() {
    let addresses = [
        0,
        1,
        PAGE_SIZE - 1,
        PAGE_SIZE,
        PAGE_SIZE + 1,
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
        LIMIT,
        LIMIT + 1,
        usize::MAX,
    ];
    for addr in addresses {
        for len in lengths {
            let end = addr as u128 + len as u128;
            let actual = plan(addr, len);
            if len == 0 {
                assert_eq!(actual, Plan::Empty);
            } else if end > LIMIT as u128 {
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

#[test]
fn maximum_nonempty_range_terminates_at_the_exact_last_page() {
    let Plan::Pages(mut cursor) = plan(0, LIMIT) else {
        panic!("the full user interval was refused");
    };
    for index in 0..LIMIT / PAGE_SIZE {
        let (page, next) = next_page(cursor).unwrap();
        assert_eq!(page, index * PAGE_SIZE);
        cursor = next;
    }
    assert_eq!(next_page(cursor), None);
}
