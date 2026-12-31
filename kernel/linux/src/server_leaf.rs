//! Two additional private frame banks for the Arm Server profile.
//! Reuse the exact low-bank leaf decoder after translating only the
//! page address. The tags and the low twelve bits must still match.
#[cfg(feature = "server-root")]
use super::{
    Perm,
    user_leaf::{
        BASE, EXTRA_FRAMES, FRAME_COUNT, PAGE_BYTES, address as bank_address,
        decode as bank_decode, encode as bank_encode, profile_address, profile_decode,
        profile_encode,
    },
};
#[cfg(feature = "server-root")]
use keruba_linux::layout::{PAGE, SERVER_POOL};

#[cfg_attr(not(feature = "server-root"), allow(unused_macros))]
macro_rules! server_leaf_source {
    ($data:ident, $step:ident, $facts:ident) => {
        $data! {
            const BANK: usize = FRAME_COUNT;
            const FIRST: usize = BANK + EXTRA_FRAMES;
            const END: usize = FIRST + 2 * BANK;
            const START: u64 = 0x55c0_0000;
            const LIMIT: u64 = 0x5dc0_0000;
            const DELTA: u64 = START - BASE;
            const STRIDE: u64 = BANK as u64 * PAGE_BYTES;
            const MASK: u64 = 0x0000_ffff_ffff_f000;
        }

        $step! {
            fn translate(frame: usize) -> (out: Option<(usize, u64)>)
            [
                requires frame >= 32768,
                ensures out == server_translate(frame),
            ]
            {
                if frame >= END {
                    return None;
                }
                let offset = frame - FIRST;
                Some((offset % BANK, DELTA + (offset / BANK) as u64 * STRIDE))
            }
        }

        $step! {
            pub(super) fn address(frame: usize) -> (out: Option<u64>)
            [ensures out == server_address_spec(frame),]
            {
                if frame < FIRST {
                    return profile_address(frame);
                }
                let (slot, shift) = translate(frame)?;
                Some(bank_address(slot)? + shift)
            }
        }

        $step! {
            pub(super) fn encode(frame: usize, perm: Perm) -> (out: Option<u64>)
            [ensures out == if frame < 65536 {
                Some(server_word(frame, perm) as u64)
            } else { None },]
            {
                if frame < FIRST {
                    return profile_encode(frame, perm);
                }
                let (slot, shift) = translate(frame)?;
                Some(bank_encode(slot, perm)? + shift)
            }
        }

        $step! {
            pub(super) fn decode(word: u64) -> (out: Result<Option<(usize, Perm)>, ()>)
            [ensures out == server_classify(word),]
            {
                let pa = word & MASK;
                if pa < START || pa >= LIMIT {
                    $facts! { prior_bank_readback(word, pa); }
                    return profile_decode(word);
                }
                let frame = FIRST + ((pa - START) / PAGE_BYTES) as usize;
                let (slot, shift) = translate(frame).ok_or(())?;
                $facts! { server_subtraction(word, pa, frame, shift); }
                let shifted = word.checked_sub(shift).ok_or(())?;
                $facts! { server_translated_readback(word, pa, frame, slot, shift, shifted); }
                let Some((index, perm)) = bank_decode(shifted)? else {
                    return Err(());
                };
                if slot != index || address(frame) != Some(pa) {
                    return Err(());
                }
                Ok(Some((frame, perm)))
            }
        }
    };
}

#[cfg(feature = "server-root")]
macro_rules! server_data {
    ($($item:tt)*) => { $($item)* };
}
#[cfg(feature = "server-root")]
macro_rules! server_step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        // Verus consumes the same explicit inequalities in the decoder.
        #[allow(clippy::manual_range_contains)]
        $vis fn $name($($args)*) -> $ret $body
    };
}
#[cfg(feature = "server-root")]
macro_rules! no_server_facts {
    ($($body:tt)*) => {};
}

#[cfg(feature = "server-root")]
server_leaf_source!(server_data, server_step, no_server_facts);

#[cfg(feature = "server-root")]
const _: () = {
    assert!(SERVER_POOL.start as u64 == START && SERVER_POOL.end as u64 == LIMIT);
    assert!(PAGE as u64 == PAGE_BYTES);
    assert!(SERVER_POOL.end - SERVER_POOL.start == 2 * BANK * PAGE);
    assert!(SERVER_POOL.start.is_multiple_of(PAGE));
    assert!(END <= u16::MAX as usize + 1);
};

#[cfg(all(test, feature = "server-root"))]
mod tests {
    use super::*;
    use keruba_linux::layout::{POOL, POOL_EXTRA, SHARED, WORKSPACE};

    #[test]
    fn every_private_frame_round_trips_and_excludes_the_workspace() {
        let addresses = POOL.chain(POOL_EXTRA).chain(SERVER_POOL).step_by(PAGE);
        assert_eq!(END, 65536);
        for (i, expected) in addresses.enumerate() {
            assert_eq!(address(i), Some(expected as u64));
            for perm in [Perm::None, Perm::Read, Perm::Write, Perm::Execute] {
                let leaf = encode(i, perm).unwrap();
                assert_eq!(decode(leaf), Ok(Some((i, perm))));
                assert_eq!(decode(leaf ^ 1), Err(()));
            }
        }
        for i in [END, usize::MAX] {
            assert_eq!(address(i), None);
            assert_eq!(encode(i, Perm::Read), None);
        }
        for pa in [
            POOL.end,
            SHARED.start,
            WORKSPACE.start,
            WORKSPACE.end - PAGE,
            SERVER_POOL.end,
        ] {
            assert_eq!(decode(pa as u64), Err(()));
        }
        assert_eq!(decode(0), Ok(None));
    }
}
