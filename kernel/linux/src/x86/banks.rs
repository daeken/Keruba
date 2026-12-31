//! Additional q35 private banks. Each bank uses the checked 64 MiB
//! leaf codec. Translate only the physical address, preserving the tag.
use super::{Perm, user_leaf};
use user_leaf::{BASE, FRAME_COUNT, PAGE_BYTES};

const SIZE: u64 = FRAME_COUNT as u64 * PAGE_BYTES;
const STARTS: &[u64] = &[
    BASE,
    0x0a00_0000,
    #[cfg(feature = "server-root")]
    0x15c0_0000,
    #[cfg(feature = "server-root")]
    0x19c0_0000,
];

pub(super) fn address(frame: usize) -> Option<u64> {
    encode(frame, Perm::None)
}

pub(super) fn encode(frame: usize, perm: Perm) -> Option<u64> {
    let delta = STARTS.get(frame / FRAME_COUNT)? - BASE;
    Some(user_leaf::encode(frame % FRAME_COUNT, perm)? + delta)
}

pub(super) fn decode(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    if word == 0 {
        return Ok(None);
    }
    // Keep all bits, including reserved bits, for exact tag validation.
    let pa = word & 0x000f_ffff_ffff_f000;
    for (bank, &start) in STARTS.iter().enumerate() {
        if (start..start + SIZE).contains(&pa) {
            let adjusted = word - (start - BASE);
            let (offset, perm) = user_leaf::decode(adjusted)?.ok_or(())?;
            return Ok(Some((bank * FRAME_COUNT + offset, perm)));
        }
    }
    Err(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use keruba_linux::layout::{PAGE, POOL, POOL_EXTRA, SERVER_POOL, user_pool_bytes};

    #[test]
    fn all_private_pages_and_tags_match_the_layout() {
        let pages = POOL.chain(POOL_EXTRA).chain(SERVER_POOL).step_by(PAGE);
        for (i, va) in pages.enumerate() {
            let pa = (va - 0x4000_0000) as u64;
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
