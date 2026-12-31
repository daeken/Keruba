#![allow(dead_code)]

#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[path = "../../kernel/linux/src/text_leaf.rs"]
mod text_leaf;

use retirement::Perm;
use std::collections::HashSet;
use text_leaf::{FRAMES, START, encode};

const BANK_START: u64 = 0x5f00_0000;
const BANK_END: u64 = 0x5fff_f000;
const PAGE: u64 = 4096;
const ADDRESS_MASK: u64 = 0x0000_ffff_ffff_f000;
const MODES: [(Perm, u64); 3] = [
    (Perm::None, 0),
    (Perm::Read, 0x0060_0000_0000_0fc3),
    (Perm::Execute, 0x0020_0000_0000_0fc3),
];

#[test]
fn exact_words_are_unique_and_recover_the_snapshot_and_permission() {
    assert_eq!(START, BANK_START);
    assert_eq!(FRAMES, 4095);
    let mut words = HashSet::with_capacity(4095 * MODES.len());
    for index in 0..4095 {
        let physical = BANK_START + index as u64 * PAGE;
        assert!((BANK_START..BANK_END).contains(&physical));
        for (perm, attributes) in MODES {
            let word = encode(index, perm).unwrap();
            assert_eq!(word, physical | attributes);
            assert_ne!(word, 0);
            let recovered_address = word & ADDRESS_MASK;
            assert_eq!(recovered_address, physical);
            assert_eq!((recovered_address - BANK_START) / PAGE, index as u64);
            let recovered_perm = MODES
                .iter()
                .find(|(_, tag)| *tag == word & !ADDRESS_MASK)
                .map(|&(p, _)| p);
            assert_eq!(recovered_perm, Some(perm));
            assert!(words.insert(word), "duplicate descriptor {word:#018x}");
        }
        assert_eq!(encode(index, Perm::Write), None);
    }
    assert_eq!(words.len(), 12_285);
    let last = encode(4094, Perm::None).unwrap();
    assert_eq!(last + PAGE, BANK_END);
}

#[test]
fn rejects_the_first_excluded_page_and_arithmetic_extremes() {
    for index in [4095, 4096, usize::MAX / 4096, usize::MAX - 4095, usize::MAX] {
        for perm in [Perm::None, Perm::Read, Perm::Write, Perm::Execute] {
            assert_eq!(encode(index, perm), None, "index={index} perm={perm:?}");
        }
    }
}
