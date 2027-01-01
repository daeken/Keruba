//! Keep the shared descriptor checks in the virt bank's coordinate system.
//! Add the RAM bias on writes and remove it on reads, including PROT_NONE.
//! Zero is the only absent descriptor, so never translate BIAS into zero.
use super::{Perm, user_leaf as virt};
use keruba_linux::xavier::layout::BIAS;

pub(super) const BASE: u64 = virt::BASE + BIAS as u64;
pub(super) const FRAME_COUNT: usize = virt::FRAME_COUNT;
pub(super) const PAGE_BYTES: u64 = virt::PAGE_BYTES;

pub(super) fn address(frame: usize) -> Option<u64> {
    virt::address(frame)?.checked_add(BIAS as u64)
}

pub(super) fn encode(frame: usize, perm: Perm) -> Option<u64> {
    virt::encode(frame, perm)?.checked_add(BIAS as u64)
}

pub(super) fn decode(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    if word == 0 {
        return Ok(None);
    }
    let raw = word.checked_sub(BIAS as u64).ok_or(())?;
    if raw == 0 {
        return Err(());
    }
    virt::decode(raw)
}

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
}
