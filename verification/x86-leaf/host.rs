#![allow(dead_code)]

#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[path = "../../kernel/linux/src/x86/user_leaf.rs"]
mod user_leaf;

use retirement::Perm;
use std::collections::HashSet;
use user_leaf::{address, decode, encode};

const START: u64 = 0x0400_0000;
const END: u64 = 0x0800_0000;
const PAGE: u64 = 4096;
const FRAMES: usize = 16_384;
const MODES: [(Perm, u64); 4] = [
    (Perm::None, 0),
    (Perm::Read, 0x8000_0000_0000_0065),
    (Perm::Write, 0x8000_0000_0000_0067),
    (Perm::Execute, 0x0000_0000_0000_0065),
];

#[test]
fn every_frame_and_permission_have_the_expected_bits_and_round_trip() {
    let mut words = HashSet::with_capacity(FRAMES * MODES.len());
    for frame in 0..FRAMES {
        let physical = START + frame as u64 * PAGE;
        assert_eq!(address(frame), Some(physical));
        for (perm, flags) in MODES {
            let word = physical | flags;
            assert_eq!(encode(frame, perm), Some(word));
            assert_eq!(decode(word), Ok(Some((frame, perm))));
            assert!(words.insert(word), "aliased word {word:#018x}");
        }
    }
    assert_eq!(words.len(), 65_536);
}

#[test]
fn changing_non_frame_bits_cannot_select_another_frame() {
    for frame in [0, FRAMES / 2, FRAMES - 1] {
        let physical = START + frame as u64 * PAGE;
        for (perm, flags) in MODES {
            for bit in (0..12).chain(26..64) {
                let altered = (physical | flags) ^ (1u64 << bit);
                let expected = match (perm, bit) {
                    (Perm::Read, 1) => Ok(Some((frame, Perm::Write))),
                    (Perm::Read, 63) => Ok(Some((frame, Perm::Execute))),
                    (Perm::Write, 1) | (Perm::Execute, 63) => Ok(Some((frame, Perm::Read))),
                    _ if altered == 0 => Ok(None),
                    _ => Err(()),
                };
                assert_eq!(decode(altered), expected, "word={altered:#018x}, bit={bit}");
            }
        }
    }
}

#[test]
fn vacancy_hidden_frame_and_unmanaged_address_are_distinct() {
    assert_eq!(decode(0), Ok(None));
    assert_eq!(decode(START), Ok(Some((0, Perm::None))));
    for frame in [FRAMES, FRAMES + 1, usize::MAX] {
        assert_eq!(address(frame), None);
        for (perm, _) in MODES {
            assert_eq!(encode(frame, perm), None);
        }
    }
    for physical in [START - PAGE, END, END + PAGE, 0x1_0000_0000] {
        for (_, flags) in MODES {
            assert_eq!(decode(physical | flags), Err(()));
        }
    }
    assert_eq!(decode(u64::MAX), Err(()));
}
