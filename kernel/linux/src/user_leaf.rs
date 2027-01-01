//! Pure user L3 descriptor encoding for the private frame banks. The hardware
//! adapter checks each observed word against the exact recorded effect.
use super::retirement::Perm;

macro_rules! user_leaf_source {
    ($data:ident, $step:ident, $facts:ident) => {
        $data! {
            pub(super) const BASE: u64 = 0x4400_0000;
            pub(super) const PAGE_BYTES: u64 = 4096;
            pub(super) const FRAME_COUNT: usize = 16384;
            const USER: u64 = 0x0020_0000_0000_0f43; // access, user page, PXN
            const RO: u64 = 0x80;
            const UXN: u64 = 0x0040_0000_0000_0000;
            const READ: u64 = USER + RO + UXN;
            const WRITE: u64 = USER + UXN;
            const EXEC: u64 = USER + RO;
        }

        $step! {
            pub(super) fn address(frame: usize) -> (out: Option<u64>)
            [
                ensures out == if frame < 16384 {
                    Some((0x4400_0000 + frame as int * 4096) as u64)
                } else { None },
            ]
            {
                if frame >= FRAME_COUNT {
                    return None;
                }
                Some(BASE + frame as u64 * PAGE_BYTES)
            }
        }

        $step! {
            pub(super) fn encode(frame: usize, perm: Perm) -> (out: Option<u64>)
            [
                ensures out == if frame < 16384 {
                    Some(leaf_word(frame, perm) as u64)
                } else { None },
            ]
            {
                let pa = address(frame)?;
                // The address and attribute bits are disjoint. Perm::None
                // is an invalid hardware descriptor retaining the frame.
                let attributes = match perm {
                    Perm::None => 0,
                    Perm::Read => READ,
                    Perm::Write => WRITE,
                    Perm::Execute => EXEC,
                };
                Some(pa + attributes)
            }
        }

        $step! {
            pub(super) fn decode(word: u64) -> (out: Result<Option<(usize, Perm)>, ()>)
            [
                ensures out == classify(word),
            ]
            {
                if word == 0 {
                    return Ok(None);
                }
                // The bank is aligned to its size. Remove only the fourteen
                // frame bits. All remaining bits must match a complete tag.
                let frame = word / PAGE_BYTES % FRAME_COUNT as u64;
                $facts! { primary_frame_bound(word, frame); }
                let tag = word - frame * PAGE_BYTES;
                $facts! { primary_tag_matches(word, frame, tag); }
                let perm = if tag == BASE {
                    Perm::None
                } else if tag == BASE + READ {
                    Perm::Read
                } else if tag == BASE + WRITE {
                    Perm::Write
                } else if tag == BASE + EXEC {
                    Perm::Execute
                } else {
                    return Err(());
                };
                Ok(Some((frame as usize, perm)))
            }
        }
    };
}

macro_rules! leaf_data {
    ($($item:tt)*) => { $($item)* };
}
macro_rules! leaf_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        // Verus consumes the same explicit inequalities in the decoder.
        #[allow(clippy::manual_range_contains)]
        $vis fn $name($($args)*) -> $ret $body
    };
}

macro_rules! no_leaf_facts {
    ($($facts:tt)*) => {};
}

user_leaf_source!(leaf_data, leaf_step, no_leaf_facts);

#[cfg_attr(any(not(feature = "large-root"), keruba_runtime), allow(unused_macros))]
macro_rules! profile_user_leaf_source {
    ($data:ident, $step:ident, $facts:ident) => {
        $data! {
            pub(super) const EXTRA_BASE: u64 = 0x4a00_0000;
            pub(super) const EXTRA_END: u64 = 0x4e00_0000;
            const EXTRA_DELTA: u64 = EXTRA_BASE - BASE;
            pub(super) const EXTRA_FRAMES: usize = ((EXTRA_END - EXTRA_BASE) / PAGE_BYTES) as usize;
            const ADDRESS_MASK: u64 = 0x0000_ffff_ffff_f000;
        }

        $step! {
            pub(super) fn profile_address(frame: usize) -> (out: Option<u64>)
            [ensures out == profile_address_spec(frame),]
            {
                if frame < FRAME_COUNT {
                    return address(frame);
                }
                let index = frame - FRAME_COUNT;
                if index >= EXTRA_FRAMES {
                    return None;
                }
                let pa = address(index)?;
                Some(pa + EXTRA_DELTA)
            }
        }

        $step! {
            pub(super) fn profile_encode(frame: usize, perm: Perm) -> (out: Option<u64>)
            [ensures out == if frame < 32768 {
                Some(profile_word(frame, perm) as u64)
            } else { None },]
            {
                if frame < FRAME_COUNT {
                    return encode(frame, perm);
                }
                let index = frame - FRAME_COUNT;
                if index >= EXTRA_FRAMES {
                    return None;
                }
                let word = encode(index, perm)?;
                Some(word + EXTRA_DELTA)
            }
        }

        $step! {
            pub(super) fn profile_decode(word: u64) -> (out: Result<Option<(usize, Perm)>, ()>)
            [ensures out == profile_classify(word),]
            {
                // Translate the second bank into the checked primary domain.
                // The primary decoder still checks all descriptor bits.
                let pa = word & ADDRESS_MASK;
                if pa < EXTRA_BASE || pa >= EXTRA_END {
                    $facts! { primary_readback(word, pa); }
                    return decode(word);
                }
                $facts! { extra_subtraction(word, pa); }
                let shifted = word.checked_sub(EXTRA_DELTA).ok_or(())?;
                $facts! { translated_readback(word, pa, shifted); }
                let Some((index, perm)) = decode(shifted)? else {
                    return Err(());
                };
                let frame = FRAME_COUNT + index;
                $facts! { exact_extra_address(word, pa, frame, perm); }
                if profile_address(frame) != Some(pa) {
                    return Err(());
                }
                Ok(Some((frame, perm)))
            }
        }
    };
}

#[cfg(all(feature = "large-root", not(keruba_runtime)))]
profile_user_leaf_source!(leaf_data, leaf_step, no_leaf_facts);

#[cfg(all(feature = "large-root", not(keruba_runtime)))]
use keruba_linux::layout::POOL_EXTRA;
#[cfg(all(feature = "large-root", not(keruba_runtime)))]
const _: () = {
    assert!(POOL_EXTRA.start as u64 == EXTRA_BASE && POOL_EXTRA.end as u64 == EXTRA_END);
    assert!(EXTRA_FRAMES <= FRAME_COUNT && EXTRA_DELTA.is_multiple_of(PAGE_BYTES));
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const FRAMES: usize = 16_384;
    const START: u64 = 0x4400_0000;
    const END: u64 = 0x4800_0000;
    const PAGE: u64 = 4096;
    // Literal values from the platform's access, PXN, UXN and RO bits.
    const MODES: [(Perm, u64); 4] = [
        (Perm::None, 0),
        (Perm::Read, 0x0060_0000_0000_0fc3),
        (Perm::Write, 0x0060_0000_0000_0f43),
        (Perm::Execute, 0x0020_0000_0000_0fc3),
    ];

    #[test]
    fn all_frames_and_permissions_match_the_platform_and_round_trip() {
        let mut words = HashSet::with_capacity(FRAMES * MODES.len());
        for frame in 0..FRAMES {
            let pa = START + frame as u64 * PAGE;
            assert!((START..END).contains(&pa));
            assert_eq!(address(frame), Some(pa));
            for (perm, flags) in MODES {
                let expected = pa | flags;
                assert_eq!(
                    encode(frame, perm),
                    Some(expected),
                    "frame={frame} {perm:?}"
                );
                assert_eq!(decode(expected), Ok(Some((frame, perm))));
                assert!(words.insert(expected), "aliased descriptor {expected:#x}");
            }
        }
        assert_eq!(words.len(), FRAMES * 4);
        assert_eq!(address(FRAMES), None);
        assert_eq!(address(usize::MAX), None);
        for (perm, _) in MODES {
            assert_eq!(encode(FRAMES, perm), None);
            assert_eq!(encode(usize::MAX, perm), None);
        }
        assert_eq!(decode(0), Ok(None));
        assert_eq!(decode(START), Ok(Some((0, Perm::None))));
        assert_ne!(START, 0);
    }

    #[test]
    fn invalid_flags_and_non_pool_addresses_are_not_leaf_entries() {
        for frame in [0, FRAMES / 2, FRAMES - 1] {
            let pa = START + frame as u64 * PAGE;
            for (_, flags) in MODES {
                let word = pa | flags;
                // Each flip changes a required descriptor bit or sets a reserved bit.
                // RO and UXN are omitted because those can select another valid mode.
                for bit in [0, 1, 2, 3, 4, 5, 6, 8, 9, 10, 11, 52, 53, 55, 63] {
                    let altered = word ^ (1u64 << bit);
                    assert_eq!(decode(altered), Err(()), "word={altered:#x} bit={bit}");
                }
            }
        }
        for pa in [START - PAGE, END, END + PAGE, 0x1_0000_0000] {
            for (_, flags) in MODES {
                assert_eq!(decode(pa | flags), Err(()));
            }
        }
        for word in [1, 2, 3, 0xfff, u64::MAX] {
            assert_eq!(decode(word), Err(()));
        }
    }

    #[cfg(all(feature = "large-root", not(keruba_runtime)))]
    #[test]
    fn profile_frames_round_trip_in_both_banks_only() {
        let count = FRAME_COUNT + EXTRA_FRAMES;
        let mut words = HashSet::with_capacity(count * MODES.len());
        for frame in 0..count {
            let pa = if frame < FRAME_COUNT {
                START + frame as u64 * PAGE
            } else {
                POOL_EXTRA.start as u64 + (frame - FRAME_COUNT) as u64 * PAGE
            };
            assert_eq!(profile_address(frame), Some(pa));
            for (perm, flags) in MODES {
                let word = pa | flags;
                assert_eq!(profile_encode(frame, perm), Some(word));
                assert_eq!(profile_decode(word), Ok(Some((frame, perm))));
                assert!(words.insert(word));
            }
        }
        assert_eq!(profile_decode(0), Ok(None));
        assert_eq!(profile_address(count), None);
        for (perm, flags) in MODES {
            assert_eq!(profile_encode(count, perm), None);
            for pa in [END, POOL_EXTRA.start as u64 - PAGE, POOL_EXTRA.end as u64] {
                assert_eq!(profile_decode(pa | flags), Err(()));
            }
        }
        let word = profile_encode(FRAME_COUNT, Perm::Write).unwrap();
        assert_eq!(profile_decode(word ^ (1 << 55)), Err(()));
    }
}
