#![allow(dead_code)]

#[path = "../../kernel/linux/src/file_tail.rs"]
mod file_tail;
#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;

use file_tail::{FileFault, ReservedPages, classify};
use retirement::Perm;

const PAGE: usize = 4096;
const PAGES: usize = 512;
const MODES: [Perm; 4] = [Perm::None, Perm::Read, Perm::Write, Perm::Execute];

#[test]
fn every_page_can_change_without_editing_its_neighbors() {
    let mut pattern = ReservedPages::EMPTY;
    for page in 0..PAGES {
        if page % 5 != 0 {
            pattern.set(page * PAGE, MODES[page % 5 - 1]);
        }
    }
    for at in 0..PAGES {
        for perm in MODES {
            let mut edited = pattern;
            edited.set(at * PAGE, perm);
            for page in 0..PAGES {
                let expected = if page == at {
                    Some(perm)
                } else {
                    [
                        None,
                        Some(Perm::None),
                        Some(Perm::Read),
                        Some(Perm::Write),
                        Some(Perm::Execute),
                    ][page % 5]
                };
                assert_eq!(
                    edited.get(page * PAGE),
                    expected,
                    "set {at}, inspect {page}"
                );
            }
            assert!(edited.clear(at * PAGE));
            assert!(!edited.clear(at * PAGE));
            for page in 0..PAGES {
                let expected = if page == at {
                    None
                } else {
                    pattern.get(page * PAGE)
                };
                assert_eq!(
                    edited.get(page * PAGE),
                    expected,
                    "clear {at}, inspect {page}"
                );
            }
        }
    }
}

#[test]
fn unaligned_addresses_and_wrapping_regions_select_the_expected_pages() {
    let mut pages = ReservedPages::EMPTY;
    assert!(pages.empty());
    let region_bytes = PAGE * PAGES;
    for i in 0..PAGES {
        pages.set(i * PAGE, MODES[i % MODES.len()]);
    }
    let second_region = region_bytes;
    assert!(!pages.empty());
    for i in 0..PAGES {
        let expected = Some(MODES[i % MODES.len()]);
        assert_eq!(pages.get(i * PAGE + PAGE - 1), expected);
        assert_eq!(pages.get(second_region + i * PAGE), expected);
    }
    assert_eq!(pages.get(usize::MAX), Some(Perm::Execute));
    assert!(pages.clear(usize::MAX));
    assert_eq!(pages.get(region_bytes - 1), None);
    for i in 0..PAGES - 1 {
        assert!(pages.clear(second_region + i * PAGE + PAGE - 1));
    }
    assert!(pages.empty());
    pages.set(0, Perm::None);
    assert!(!pages.empty());
}

#[test]
fn only_permitted_accesses_to_present_reservations_classify_as_beyond_eof() {
    use FileFault::{BeyondEof, Permission};
    const CASES: [(Option<Perm>, [Option<FileFault>; 4]); 5] = [
        (None, [None, None, None, None]),
        (Some(Perm::None), [Some(Permission); 4]),
        (
            Some(Perm::Read),
            [
                Some(BeyondEof),
                Some(Permission),
                Some(Permission),
                Some(Permission),
            ],
        ),
        (
            Some(Perm::Write),
            [
                Some(BeyondEof),
                Some(BeyondEof),
                Some(Permission),
                Some(Permission),
            ],
        ),
        (
            Some(Perm::Execute),
            [
                Some(BeyondEof),
                Some(Permission),
                Some(BeyondEof),
                Some(Permission),
            ],
        ),
    ];
    let accesses = [(false, false), (true, false), (false, true), (true, true)];
    for (perm, expected) in CASES {
        let mut pages = ReservedPages::EMPTY;
        if let Some(perm) = perm {
            pages.set(PAGE - 1, perm);
        }
        for ((write, execute), result) in accesses.into_iter().zip(expected) {
            assert_eq!(classify(pages.get(0), write, execute), result);
        }
    }
}
