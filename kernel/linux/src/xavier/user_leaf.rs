//! Keep the shared descriptor checks in the virt bank's coordinate system.
//! Add the RAM bias on writes and remove it on reads, including PROT_NONE.
//! Zero is the only absent descriptor, so never translate BIAS into zero.
use super::{Perm, user_leaf as virt};
use keruba_linux::xavier::layout::BIAS;

macro_rules! xavier_user_leaf_source {
    ($data:ident, $step:ident, $facts:ident) => {
        $data! {
            pub(super) const BASE: u64 = virt::BASE + BIAS as u64;
            pub(super) const FRAME_COUNT: usize = virt::FRAME_COUNT;
            pub(super) const PAGE_BYTES: u64 = virt::PAGE_BYTES;
        }

        $step! {
            pub(super) fn address(frame: usize) -> (out: Option<u64>)
            [ensures out == xavier_address(frame),]
            {
                virt::address(frame)?.checked_add(BIAS as u64)
            }
        }

        $step! {
            pub(super) fn encode(frame: usize, perm: Perm) -> (out: Option<u64>)
            [ensures out == if frame < 16384 {
                Some(xavier_word(frame, perm) as u64)
            } else { None },]
            {
                virt::encode(frame, perm)?.checked_add(BIAS as u64)
            }
        }

        $step! {
            pub(super) fn decode(word: u64) -> (out: Result<Option<(usize, Perm)>, ()>)
            [ensures out == xavier_classify(word),]
            {
                if word == 0 {
                    return Ok(None);
                }
                let raw = word.checked_sub(BIAS as u64).ok_or(())?;
                if raw == 0 {
                    return Err(());
                }
                $facts! { translated_classification(word, raw); }
                virt::decode(raw)
            }
        }
    };
}

macro_rules! leaf_data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! leaf_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

macro_rules! no_leaf_facts {
    ($($facts:tt)*) => {};
}

xavier_user_leaf_source!(leaf_data, leaf_step, no_leaf_facts);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relocated_bank_round_trips() {
        assert_eq!(BASE, 0x8400_0000);
        for frame in 0..FRAME_COUNT {
            let expected = BASE + frame as u64 * PAGE_BYTES;
            assert_eq!(address(frame), Some(expected));
            for perm in [Perm::None, Perm::Read, Perm::Write, Perm::Execute] {
                let leaf = encode(frame, perm).unwrap();
                assert_eq!(leaf & 0x0000_ffff_ffff_f000, expected);
                assert_eq!(decode(leaf), Ok(Some((frame, perm))));
                assert!(decode(virt::encode(frame, perm).unwrap()).is_err());
            }
        }
        assert_eq!(address(FRAME_COUNT), None);
        assert_eq!(encode(FRAME_COUNT, Perm::Read), None);
        assert_eq!(decode(0), Ok(None));
        for invalid in [1, BIAS as u64, BASE - PAGE_BYTES, 0x8800_0000, u64::MAX] {
            assert!(decode(invalid).is_err());
        }
    }

    #[test]
    fn relocated_words_match_the_physical_address_and_permissions() {
        let modes = [
            (Perm::None, 0),
            (Perm::Read, 0x0060_0000_0000_0fc3),
            (Perm::Write, 0x0060_0000_0000_0f43),
            (Perm::Execute, 0x0020_0000_0000_0fc3),
        ];
        for (frame, pa) in [(0, 0x8400_0000), (1, 0x8400_1000), (16383, 0x87ff_f000)] {
            assert_eq!(address(frame), Some(pa));
            for (perm, attributes) in modes {
                let word = pa | attributes;
                assert_eq!(encode(frame, perm), Some(word));
                assert_eq!(decode(word), Ok(Some((frame, perm))));
                // Within a frame, only RO and UXN can change the mode.
                for bit in (0..12).chain(26..64) {
                    let altered = word ^ (1u64 << bit);
                    let expected = match (perm, bit) {
                        (Perm::Read, 7) => Ok(Some((frame, Perm::Write))),
                        (Perm::Read, 54) => Ok(Some((frame, Perm::Execute))),
                        (Perm::Write, 7) | (Perm::Execute, 54) => Ok(Some((frame, Perm::Read))),
                        _ => Err(()),
                    };
                    assert_eq!(decode(altered), expected, "word={altered:#018x}, bit={bit}");
                }
            }
        }
        for frame in [16_384, usize::MAX] {
            assert_eq!(address(frame), None);
            for (perm, _) in modes {
                assert_eq!(encode(frame, perm), None);
            }
        }
        for pa in [0x83ff_f000, 0x8800_0000, 0x8800_1000] {
            for (_, attributes) in modes {
                assert_eq!(decode(pa | attributes), Err(()));
            }
        }
    }
}
