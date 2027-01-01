//! The Arm developer pool adds contiguous banks without changing legacy tags.
use super::{Perm, server_leaf, user_leaf};
use keruba_linux::layout::{ARM_BOOTSTRAP_POOL, PAGE, POOL, POOL_EXTRA, SERVER_POOL};
use user_leaf::{BASE, FRAME_COUNT};

const LEGACY: usize = 4 * FRAME_COUNT;
const BANK_BYTES: usize = FRAME_COUNT * PAGE;
const END: usize = LEGACY + (ARM_BOOTSTRAP_POOL.end - ARM_BOOTSTRAP_POOL.start) / PAGE;
const ADDRESS_MASK: u64 = 0x0000_ffff_ffff_f000;
const _: () = {
    assert!(
        LEGACY * PAGE
            == POOL.end - POOL.start + POOL_EXTRA.end - POOL_EXTRA.start + SERVER_POOL.end
                - SERVER_POOL.start
    );
    assert!(ARM_BOOTSTRAP_POOL.start >= SERVER_POOL.end);
    assert!(ARM_BOOTSTRAP_POOL.start.is_multiple_of(BANK_BYTES));
    assert!(ARM_BOOTSTRAP_POOL.end.is_multiple_of(BANK_BYTES));
};

pub(super) fn address(frame: usize) -> Option<u64> {
    if frame < LEGACY {
        server_leaf::address(frame)
    } else {
        encode(frame, Perm::None)
    }
}

pub(super) fn encode(frame: usize, perm: Perm) -> Option<u64> {
    if frame < LEGACY {
        return server_leaf::encode(frame, perm);
    }
    if frame >= END {
        return None;
    }
    let offset = frame - LEGACY;
    let bank = ARM_BOOTSTRAP_POOL.start + (offset / FRAME_COUNT) * BANK_BYTES;
    Some(user_leaf::encode(offset % FRAME_COUNT, perm)? + (bank as u64 - BASE))
}

pub(super) fn decode(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    let pa = (word & ADDRESS_MASK) as usize;
    if !ARM_BOOTSTRAP_POOL.contains(&pa) {
        return server_leaf::decode(word);
    }
    let bank = pa & !(BANK_BYTES - 1);
    let word = word.checked_sub(bank as u64 - BASE).ok_or(())?;
    let (frame, perm) = user_leaf::decode(word)?.ok_or(())?;
    Ok(Some((
        LEGACY + (bank - ARM_BOOTSTRAP_POOL.start) / PAGE + frame,
        perm,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_bank_descriptors_preserve_all_tags_and_reserved_bits() {
        for (i, pa) in ARM_BOOTSTRAP_POOL.step_by(PAGE).enumerate() {
            let frame = LEGACY + i;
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
