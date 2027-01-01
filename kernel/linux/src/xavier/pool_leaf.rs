//! Exact ARM64 user-leaf permissions for dynamically selected RAM pages.
use super::{Perm, user_leaf as virt};
use keruba_linux::xavier::FrameMap;

const PA_MASK: u64 = 0x0000_00ff_ffff_f000;
const _: () = assert!(virt::BASE & PA_MASK == virt::BASE && virt::PAGE_BYTES == 4096);

pub(super) fn encode(map: &FrameMap, frame: usize, perm: Perm) -> Option<u64> {
    let pa = map.address(frame)?;
    let tag = virt::encode(0, perm)? & !PA_MASK;
    Some(pa | tag)
}

pub(super) fn decode(map: &FrameMap, word: u64) -> Result<Option<(usize, Perm)>, ()> {
    if word == 0 {
        return Ok(None);
    }
    // Move only the physical address to the checked low-bank frame zero.
    // Bits above the 40-bit PA and all low bits remain visible to the codec.
    let shifted = (word & !PA_MASK) | virt::BASE;
    let Some((0, perm)) = virt::decode(shifted)? else {
        return Err(());
    };
    let frame = map.frame(word & PA_MASK).ok_or(())?;
    Ok(Some((frame, perm)))
}

#[cfg(test)]
#[path = "frames_fixture.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use keruba_linux::xavier::memory_map;

    const MODES: [(Perm, u64); 4] = [
        (Perm::None, 0),
        (Perm::Read, 0x0060_0000_0000_0fc3),
        (Perm::Write, 0x0060_0000_0000_0f43),
        (Perm::Execute, 0x0020_0000_0000_0fc3),
    ];

    #[test]
    fn exact_tags_on_high_and_low_pages_and_prot_none() {
        let blob = fixture::blob();
        let ram = memory_map(&blob, 0x8300_0000, 0x9100_0000).unwrap();
        let map = FrameMap::new(&ram).unwrap();
        assert_eq!(decode(&map, 0), Ok(None));
        assert_eq!(encode(&map, map.len(), Perm::Read), None);
        assert_eq!(encode(&map, usize::MAX, Perm::None), None);
        for pa in [0x8400_0000, 0x1_0000_0000, 0x1_0000_3000, (1 << 40) - 4096] {
            let frame = map.frame(pa).unwrap();
            for (perm, tag) in MODES {
                let word = pa | tag;
                assert_eq!(encode(&map, frame, perm), Some(word));
                assert_eq!(decode(&map, word), Ok(Some((frame, perm))));
                for bit in [
                    0, 1, 2, 3, 4, 5, 6, 8, 9, 10, 11, 40, 47, 51, 52, 53, 55, 63,
                ] {
                    assert_eq!(
                        decode(&map, word ^ (1u64 << bit)),
                        Err(()),
                        "word={word:#x} bit={bit}"
                    );
                }
            }
        }
        for pa in [
            0,
            0x8000_0000,
            0x83e0_0000,
            0x9100_0000,
            0x9300_0000,
            0x1_0000_4000,
            1 << 40,
        ] {
            for (_, tag) in MODES {
                if pa | tag != 0 {
                    assert_eq!(decode(&map, pa | tag), Err(()));
                }
            }
        }
        assert_eq!(decode(&map, u64::MAX), Err(()));
    }
}
