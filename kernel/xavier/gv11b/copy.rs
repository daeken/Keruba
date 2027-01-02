// GV11B asynchronous virtual-memory copy packets.
//
// NVIDIA's Volta GPFIFO and copy-engine class definitions:
// https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/src/common/sdk/nvidia/inc/class/clc36f.h
// https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/src/common/sdk/nvidia/inc/class/clc3b5.h
//
// Nouveau selects C3B5 on its async COPY path and uses a virtually addressed
// multiline pitch copy:
// https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nouveau_bo.c
// https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nouveau_boa0b5.c

pub const COPY_WORD_COUNT: usize = 17;

const WORD_BYTES: u32 = 4;
const VA_LIMIT: u64 = 1 << 32;
const GPFIFO_MAX_WORDS: usize = (1 << 21) - 1;

const COPY_SUBCHANNEL: u32 = 4;
const COPY_CLASS: u32 = 0xc3b5;
const SET_OBJECT: u32 = 0x000;
const SET_SEMAPHORE: u32 = 0x240;
const LAUNCH_DMA: u32 = 0x300;
const SET_ADDRESSES: u32 = 0x400;

// Non-pipelined, SYS flush, one-word semaphore release, pitch input and output,
// multiline mode. A line count of one makes pitches equal to the exact length.
const COPY_AND_RELEASE: u32 = 2 | (1 << 2) | (1 << 3) | (1 << 7) | (1 << 8) | (1 << 9);

pub(super) fn bind() -> [u32; 2] {
    [increment(SET_OBJECT, 1), COPY_CLASS].map(u32::to_le)
}

pub(super) fn increment(method: u32, count: u32) -> u32 {
    (1 << 29) | (count << 16) | (COPY_SUBCHANNEL << 13) | (method >> 2)
}

fn overlaps(start: u32, end: u64, other_start: u32, other_end: u64) -> bool {
    u64::from(start) < other_end && u64::from(other_start) < end
}

/// Encode a virtual pitch-to-pitch byte copy followed by a system-scope fence.
///
/// All addresses must be four-byte aligned and all three ranges must be
/// disjoint within the low 32-bit GPU VA space. The caller must keep the
/// backing ranges live and non-aliasing, and choose a fresh fence token.
/// Each returned word is little-endian for direct storage in DMA memory.
pub fn linear_copy(
    source: u32,
    destination: u32,
    length: u32,
    fence: u32,
    token: u32,
) -> Option<[u32; COPY_WORD_COUNT]> {
    let source_end = u64::from(source) + u64::from(length);
    let destination_end = u64::from(destination) + u64::from(length);
    let fence_end = u64::from(fence) + u64::from(WORD_BYTES);
    if length == 0
        || (source | destination | fence) & (WORD_BYTES - 1) != 0
        || source_end > VA_LIMIT
        || destination_end > VA_LIMIT
        || overlaps(source, source_end, destination, destination_end)
        || overlaps(source, source_end, fence, fence_end)
        || overlaps(destination, destination_end, fence, fence_end)
    {
        return None;
    }

    Some(
        [
            increment(SET_OBJECT, 1),
            COPY_CLASS,
            increment(SET_SEMAPHORE, 3),
            0, // Fence address high word.
            fence,
            token,
            increment(SET_ADDRESSES, 8),
            0, // Source address high word.
            source,
            0, // Destination address high word.
            destination,
            length, // Input pitch.
            length, // Output pitch.
            length, // Bytes per line.
            1,      // Line count.
            increment(LAUNCH_DMA, 1),
            COPY_AND_RELEASE,
        ]
        .map(u32::to_le),
    )
}

/// Encode one unconditional user GPFIFO entry for a low 32-bit pushbuffer VA.
///
/// `word_count` is the number of dwords in the pushbuffer. The two returned
/// words are little-endian for direct storage in DMA memory.
pub fn gpfifo_entry(push_va: u32, word_count: usize) -> Option<[u32; 2]> {
    if push_va & (WORD_BYTES - 1) != 0 || !(1..=GPFIFO_MAX_WORDS).contains(&word_count) {
        return None;
    }
    let push_end = u64::from(push_va) + (word_count as u64) * u64::from(WORD_BYTES);
    if push_end > VA_LIMIT {
        return None;
    }

    Some([push_va, (word_count as u32) << 10].map(u32::to_le))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_volta_copy_and_system_release_methods() {
        let words = linear_copy(0x3000, 0x5000, 64, 0x7000, 0xd00d_feed).unwrap();
        assert_eq!(
            words.map(u32::from_le),
            [
                0x2001_8000,
                0xc3b5,
                0x2003_8090,
                0,
                0x7000,
                0xd00d_feed,
                0x2008_8100,
                0,
                0x3000,
                0,
                0x5000,
                64,
                64,
                64,
                1,
                0x2001_80c0,
                0x038e,
            ]
        );
    }

    #[test]
    fn preserves_exact_extent_for_small_and_full_picture_copies() {
        for length in [1, 65, 65_536, 8_294_400] {
            let words = linear_copy(0x1000, 0x0100_0000, length, 0x0200_0000, 8).unwrap();
            assert_eq!(words[11..14], [length.to_le(); 3]);
            assert_eq!(words[14], 1u32.to_le());
        }
    }

    #[test]
    fn rejects_invalid_or_overlapping_copy_ranges() {
        for (source, destination, length, fence) in [
            (0x1000, 0x2000, 0, 0x3000),
            (0x1001, 0x2000, 64, 0x3000),
            (0x1000, 0x2002, 64, 0x3000),
            (0x1000, 0x2000, 64, 0x3001),
            (0x1000, 0x103c, 65, 0x3000),
            (0x103c, 0x1000, 65, 0x3000),
            (0x1000, 0x2000, 65, 0x1040),
            (0x1000, 0x2000, 65, 0x2040),
            (0xffff_fffc, 0x2000, 5, 0x3000),
            (0x1000, 0xffff_fffc, 5, 0x3000),
        ] {
            assert!(linear_copy(source, destination, length, fence, 1).is_none());
        }

        assert!(linear_copy(0x1000, 0x1040, 64, 0x1080, 1).is_some());
        assert!(linear_copy(0x1000, 0x2000, 64, 0xffff_fffc, 1).is_some());
        assert!(linear_copy(0xffff_fffc, 0x2000, 4, 0x3000, 1).is_some());
    }

    #[test]
    fn encodes_the_dword_count_and_bounds_gpfifo_fetches() {
        assert_eq!(
            gpfifo_entry(0x4000, COPY_WORD_COUNT)
                .unwrap()
                .map(u32::from_le),
            [0x4000, 0x4400]
        );
        assert_eq!(
            gpfifo_entry(0x4000, GPFIFO_MAX_WORDS)
                .unwrap()
                .map(u32::from_le),
            [0x4000, 0x7fff_fc00]
        );
        assert!(gpfifo_entry(0x4000, 0).is_none());
        assert!(gpfifo_entry(0x4000, GPFIFO_MAX_WORDS + 1).is_none());
        assert!(gpfifo_entry(0x4001, 1).is_none());
        assert!(gpfifo_entry(0xffff_fffc, 2).is_none());
        assert!(gpfifo_entry(0xffff_fffc, 1).is_some());
    }
}
