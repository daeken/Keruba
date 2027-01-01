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
            const BOOTSTRAP: bool = cfg!(feature = "bootstrap");
            const BOOTSTRAP_LOW: u64 = 0x5000_0000;
            const BOOTSTRAP_LOW_END: u64 = 0x7c00_0000;
            const BOOTSTRAP_HIGH: u64 = 0x1_0000_0000;
            const BOOTSTRAP_HIGH_END: u64 = 0x1_4000_0000;
            const LEGACY_BANKS: usize = 4;
            const BOOTSTRAP_SPLIT: usize = LEGACY_BANKS + ((BOOTSTRAP_LOW_END - BOOTSTRAP_LOW) / SIZE) as usize;
            const BOOTSTRAP_END: usize = BOOTSTRAP_SPLIT + ((BOOTSTRAP_HIGH_END - BOOTSTRAP_HIGH) / SIZE) as usize;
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
                    _ if BOOTSTRAP && LEGACY_BANKS <= bank && bank < BOOTSTRAP_SPLIT => {
                        Some(BOOTSTRAP_LOW + (bank - LEGACY_BANKS) as u64 * SIZE)
                    }
                    _ if BOOTSTRAP && BOOTSTRAP_SPLIT <= bank && bank < BOOTSTRAP_END => {
                        Some(BOOTSTRAP_HIGH + (bank - BOOTSTRAP_SPLIT) as u64 * SIZE)
                    }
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
                } else if BOOTSTRAP && BOOTSTRAP_LOW <= pa && pa < BOOTSTRAP_LOW_END {
                    let offset = (pa - BOOTSTRAP_LOW) / SIZE;
                    Some((LEGACY_BANKS + offset as usize, BOOTSTRAP_LOW + offset * SIZE))
                } else if BOOTSTRAP && BOOTSTRAP_HIGH <= pa && pa < BOOTSTRAP_HIGH_END {
                    let offset = (pa - BOOTSTRAP_HIGH) / SIZE;
                    Some((BOOTSTRAP_SPLIT + offset as usize, BOOTSTRAP_HIGH + offset * SIZE))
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
                let bank = frame / FRAME_COUNT;
                let start = start(bank)?;
                $facts! { bank_bounds(bank, start); }
                let delta = start - BASE;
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
                $facts! {
                    address_at_most_word(word);
                    located_bank(pa, bank, start);
                }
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

#[cfg(all(keruba_x86, feature = "bootstrap"))]
use keruba_linux::layout::BOOTSTRAP_POOLS;

#[cfg(all(keruba_x86, feature = "bootstrap"))]
const _: () = {
    assert!(BOOTSTRAP_LOW as usize == BOOTSTRAP_POOLS[0].start);
    assert!(BOOTSTRAP_LOW_END as usize == BOOTSTRAP_POOLS[0].end);
    assert!(BOOTSTRAP_HIGH as usize == BOOTSTRAP_POOLS[1].start);
    assert!(BOOTSTRAP_HIGH_END as usize == BOOTSTRAP_POOLS[1].end);
};

#[cfg(test)]
mod tests {
    use super::*;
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
