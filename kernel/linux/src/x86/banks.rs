//! Additional q35 private banks. Each bank uses the checked 64 MiB
//! leaf codec. Translate only the physical address, preserving the tag.
use super::{Perm, user_leaf};
use user_leaf::{BASE, FRAME_COUNT, PAGE_BYTES};

macro_rules! x86_banks_source {
    ($data:ident, $step:ident, $facts:ident) => {
        $data! {
            const SIZE: u64 = FRAME_COUNT as u64 * PAGE_BYTES;
            const EXTRA: u64 = 0x0a00_0000;
            const SERVER_LOW: u64 = 0x15c0_0000;
            const SERVER_HIGH: u64 = 0x19c0_0000;
            const SERVER: bool = cfg!(feature = "server-root");
        }

        $step! {
            fn start(bank: usize) -> (out: Option<u64>)
            [ensures out == bank_start(bank),]
            {
                match bank {
                    0 => Some(BASE),
                    1 => Some(EXTRA),
                    2 if SERVER => Some(SERVER_LOW),
                    3 if SERVER => Some(SERVER_HIGH),
                    _ => None,
                }
            }
        }

        $step! {
            fn locate(pa: u64) -> (out: Option<(usize, u64)>)
            [ensures out == bank_location(pa),]
            {
                if BASE <= pa && pa < BASE + SIZE {
                    Some((0, BASE))
                } else if EXTRA <= pa && pa < EXTRA + SIZE {
                    Some((1, EXTRA))
                } else if SERVER && SERVER_LOW <= pa && pa < SERVER_LOW + SIZE {
                    Some((2, SERVER_LOW))
                } else if SERVER && SERVER_HIGH <= pa && pa < SERVER_HIGH + SIZE {
                    Some((3, SERVER_HIGH))
                } else {
                    None
                }
            }
        }

        $step! {
            pub(super) fn address(frame: usize) -> (out: Option<u64>)
            [ensures out == private_word(frame, Perm::None),]
            {
                encode(frame, Perm::None)
            }
        }

        $step! {
            pub(super) fn encode(frame: usize, perm: Perm) -> (out: Option<u64>)
            [ensures out == private_word(frame, perm),]
            {
                let delta = start(frame / FRAME_COUNT)? - BASE;
                Some(user_leaf::encode(frame % FRAME_COUNT, perm)? + delta)
            }
        }

        $step! {
            pub(super) fn decode(word: u64) -> (out: Result<Option<(usize, Perm)>, ()>)
            [ensures out == private_classify(word),]
            {
                if word == 0 {
                    return Ok(None);
                }
                let pa = word & 0x000f_ffff_ffff_f000;
                let (bank, start) = locate(pa).ok_or(())?;
                // Keep all bits, including reserved bits, for exact tag validation.
                $facts! { address_at_most_word(word); }
                let adjusted = word - (start - BASE);
                let (offset, perm) = user_leaf::decode(adjusted)?.ok_or(())?;
                $facts! { classified_offset(adjusted, offset, perm); }
                Ok(Some((bank * FRAME_COUNT + offset, perm)))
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
        // Keep the same integer inequalities in the Verus and native bodies.
        #[allow(clippy::manual_range_contains)]
        $vis fn $name($($args)*) -> $ret $body
    };
}
macro_rules! native_facts {
    ($($item:tt)*) => {};
}

x86_banks_source!(native_data, native_step, native_facts);

#[cfg(feature = "bootstrap")]
use keruba_linux::layout::BOOTSTRAP_POOLS;

#[cfg(feature = "bootstrap")]
const LEGACY_FRAMES: usize = 4 * FRAME_COUNT;

#[cfg(feature = "bootstrap")]
const _: () = {
    let bank = SIZE as usize;
    assert!(BOOTSTRAP_POOLS[0].start.is_multiple_of(bank));
    assert!(BOOTSTRAP_POOLS[0].end.is_multiple_of(bank));
    assert!(BOOTSTRAP_POOLS[1].start.is_multiple_of(bank));
    assert!(BOOTSTRAP_POOLS[1].end.is_multiple_of(bank));
    assert!(BOOTSTRAP_POOLS[0].start < BOOTSTRAP_POOLS[0].end);
    assert!(BOOTSTRAP_POOLS[0].end < BOOTSTRAP_POOLS[1].start);
    assert!(BOOTSTRAP_POOLS[1].start < BOOTSTRAP_POOLS[1].end);
    assert!(BOOTSTRAP_POOLS[1].end <= 1 << 52); // Physical address bits in a PTE.
};

#[cfg(feature = "bootstrap")]
pub(super) fn bootstrap_address(frame: usize) -> Option<u64> {
    if frame < LEGACY_FRAMES {
        address(frame)
    } else {
        bootstrap_encode(frame, Perm::None)
    }
}

#[cfg(feature = "bootstrap")]
pub(super) fn bootstrap_encode(frame: usize, perm: Perm) -> Option<u64> {
    let Some(mut bank) = (frame / FRAME_COUNT).checked_sub(LEGACY_FRAMES / FRAME_COUNT) else {
        return encode(frame, perm);
    };
    for pool in BOOTSTRAP_POOLS {
        let banks = pool.len() / SIZE as usize;
        if bank < banks {
            let start = pool.start as u64 + bank as u64 * SIZE;
            return Some(start - BASE + user_leaf::encode(frame % FRAME_COUNT, perm)?);
        }
        bank -= banks;
    }
    None
}

#[cfg(feature = "bootstrap")]
pub(super) fn bootstrap_decode(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    let pa = (word & 0x000f_ffff_ffff_f000) as usize;
    let mut first_frame = LEGACY_FRAMES;
    for pool in BOOTSTRAP_POOLS {
        if pool.contains(&pa) {
            let bank = (pa - pool.start) / SIZE as usize;
            let start = pool.start as u64 + bank as u64 * SIZE;
            let (frame, perm) = user_leaf::decode(word - (start - BASE))?.ok_or(())?;
            return Ok(Some((first_frame + bank * FRAME_COUNT + frame, perm)));
        }
        first_frame += pool.len() / PAGE_BYTES as usize;
    }
    decode(word)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "bootstrap")]
    use super::{
        bootstrap_address as address, bootstrap_decode as decode, bootstrap_encode as encode,
    };
    use keruba_linux::layout::{PAGE, POOL, POOL_EXTRA, SERVER_POOL, user_pool_bytes};

    #[test]
    fn all_private_pages_and_tags_match_the_layout() {
        let pages = [POOL, POOL_EXTRA, SERVER_POOL]
            .into_iter()
            .flat_map(|pool| pool.step_by(PAGE))
            .map(|va| va - 0x4000_0000);
        #[cfg(feature = "bootstrap")]
        let pages = pages.chain(
            BOOTSTRAP_POOLS
                .into_iter()
                .flat_map(|pool| pool.step_by(PAGE)),
        );
        for (i, pa) in pages.enumerate() {
            let pa = pa as u64;
            assert_eq!(address(i), Some(pa));
            for p in [Perm::None, Perm::Read, Perm::Write, Perm::Execute] {
                let word = encode(i, p).unwrap();
                assert_eq!(word & 0x000f_ffff_ffff_f000, pa);
                assert_eq!(decode(word), Ok(Some((i, p))));
                assert_eq!(decode(word ^ 1), Err(()));
                assert_eq!(decode(word | 1 << 60), Err(()));
            }
        }
        assert_eq!(decode(0), Ok(None));
        assert_eq!(decode(0x0800_0000 | 0x65), Err(()));
        assert_eq!(decode(0x0e00_0000 | 0x65), Err(()));
        assert_eq!(decode(0x1dc0_0000 | 0x65), Err(()));
        assert_eq!(address(user_pool_bytes() / PAGE), None);
        assert_eq!(encode(usize::MAX, Perm::Read), None);
    }
}
