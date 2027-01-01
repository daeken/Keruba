//! The Arm developer pool adds contiguous banks without changing legacy tags.
#[cfg(feature = "bootstrap")]
use super::{Perm, server_leaf, user_leaf};
#[cfg(feature = "bootstrap")]
use keruba_linux::layout::{ARM_BOOTSTRAP_POOL, PAGE, POOL, POOL_EXTRA, SERVER_POOL};
#[cfg(feature = "bootstrap")]
use user_leaf::{BASE, FRAME_COUNT, PAGE_BYTES};

macro_rules! arm_bootstrap_leaf_source {
    ($data:ident, $step:ident, $facts:ident) => {
        $data! {
            const LEGACY: usize = 4 * FRAME_COUNT;
            const START: u64 = 0x9000_0000;
            const LIMIT: u64 = 0xfc00_0000;
            const BANK_BYTES: u64 = FRAME_COUNT as u64 * PAGE_BYTES;
            const END: usize = LEGACY + ((LIMIT - START) / PAGE_BYTES) as usize;
            const ADDRESS_MASK: u64 = 0x0000_ffff_ffff_f000;
        }

        $step! {
            fn encode_extra(frame: usize, perm: Perm) -> (out: Option<u64>)
            [ensures out == extra_word(frame, perm),]
            {
                if frame < LEGACY || frame >= END {
                    return None;
                }
                let offset = frame - LEGACY;
                let index = (offset / FRAME_COUNT) as u64;
                $facts! {
                    split_frame(offset, index);
                    assert(index < 27);
                    assert(BANK_BYTES == 0x0400_0000);
                    assert((START as int + index as int * BANK_BYTES as int) < 0xfc00_0000);
                }
                let bank = START + index * BANK_BYTES;
                Some(user_leaf::encode(offset % FRAME_COUNT, perm)? + (bank - BASE))
            }
        }

        $step! {
            fn decode_extra(word: u64) -> (out: Option<Result<(usize, Perm), ()>>)
            [ensures out == extra_classify(word),]
            {
                let pa = word & ADDRESS_MASK;
                if pa < START || pa >= LIMIT {
                    return None;
                }
                $facts! { lemma_fundamental_div_mod(pa as int, 0x0400_0000); }
                let bank = (pa / BANK_BYTES) * BANK_BYTES;
                $facts! { physical_bounds(word, pa, bank); }
                let Some(shifted) = word.checked_sub(bank - BASE) else {
                    return Some(Err(()));
                };
                $facts! { translated_classify(word, pa, bank, shifted); }
                let Ok(Some((slot, perm))) = user_leaf::decode(shifted) else {
                    return Some(Err(()));
                };
                Some(Ok((LEGACY + ((bank - START) / PAGE_BYTES) as usize + slot, perm)))
            }
        }
    };
}

macro_rules! native_data {
    ($($item:tt)*) => { $($item)* };
}
macro_rules! native_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        #[allow(clippy::manual_range_contains)]
        $vis fn $name($($args)*) -> $ret $body
    };
}
macro_rules! native_facts {
    ($($item:tt)*) => {};
}

#[cfg(feature = "bootstrap")]
arm_bootstrap_leaf_source!(native_data, native_step, native_facts);

#[cfg(feature = "bootstrap")]
const _: () = {
    assert!(
        LEGACY * PAGE
            == POOL.end - POOL.start + POOL_EXTRA.end - POOL_EXTRA.start + SERVER_POOL.end
                - SERVER_POOL.start
    );
    assert!(PAGE as u64 == PAGE_BYTES);
    assert!(START as usize == ARM_BOOTSTRAP_POOL.start && LIMIT as usize == ARM_BOOTSTRAP_POOL.end);
    assert!(ARM_BOOTSTRAP_POOL.start >= SERVER_POOL.end);
    assert!(START.is_multiple_of(BANK_BYTES) && LIMIT.is_multiple_of(BANK_BYTES));
};

#[cfg(feature = "bootstrap")]
pub(super) fn address(frame: usize) -> Option<u64> {
    if frame < LEGACY {
        server_leaf::address(frame)
    } else {
        encode_extra(frame, Perm::None)
    }
}

#[cfg(feature = "bootstrap")]
pub(super) fn encode(frame: usize, perm: Perm) -> Option<u64> {
    if frame < LEGACY {
        server_leaf::encode(frame, perm)
    } else {
        encode_extra(frame, perm)
    }
}

#[cfg(feature = "bootstrap")]
pub(super) fn decode(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    match decode_extra(word) {
        Some(result) => result.map(Some),
        None => server_leaf::decode(word),
    }
}

#[cfg(all(test, feature = "bootstrap"))]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_descriptors_preserve_bank_addresses_and_all_tags() {
        let pages = [POOL, POOL_EXTRA, SERVER_POOL, ARM_BOOTSTRAP_POOL]
            .into_iter()
            .flat_map(|range| range.step_by(PAGE));
        for (frame, pa) in pages.enumerate() {
            assert_eq!(address(frame), Some(pa as u64));
            for perm in [Perm::None, Perm::Read, Perm::Write, Perm::Execute] {
                let word = encode(frame, perm).unwrap();
                assert_eq!(word & ADDRESS_MASK, pa as u64);
                assert_eq!(decode(word), Ok(Some((frame, perm))));
                assert_eq!(decode(word ^ 1), Err(()));
                assert_eq!(decode(word | (1 << 63)), Err(()));
            }
        }
        assert_eq!(address(END), None);
        assert_eq!(decode(ARM_BOOTSTRAP_POOL.end as u64), Err(()));
        assert_eq!(
            decode(ARM_BOOTSTRAP_POOL.start as u64 - PAGE as u64),
            Err(())
        );
    }
}
