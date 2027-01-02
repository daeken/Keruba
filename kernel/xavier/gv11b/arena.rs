//! Pinned coherent memory for the one-channel GV11B copy smoke test.

use super::{channel, copy, vm};
use core::mem::{offset_of, size_of};
use core::ops::Range;

const PAGE_SIZE: usize = vm::PAGE_SIZE;
const PAGE_WORDS: usize = PAGE_SIZE / size_of::<u32>();
type Page = [u32; PAGE_WORDS];

const ADDRESS_SPACE_END: u64 = 1 << 32;
const BAR2_LIMIT: u64 = 0x01ff_ffff;
const CHANNEL_LIMIT: u64 = 0x001f_ffff;
const BAR2_METHOD_VA: u32 = 0x10000;
const METHOD_PAGES: usize = 4;
const RING_VA: u32 = 0x10_0000;
const PUSH_VA: u32 = RING_VA + PAGE_SIZE as u32;
const SOURCE_VA: u32 = PUSH_VA + PAGE_SIZE as u32;
const DESTINATION_VA: u32 = SOURCE_VA + PAGE_SIZE as u32;
const FENCE_VA: u32 = DESTINATION_VA + PAGE_SIZE as u32;

const PAYLOAD_BYTES: usize = 64;
const PAYLOAD_OFFSET: usize = 128;
const PAYLOAD_FIRST_WORD: usize = PAYLOAD_OFFSET / size_of::<u32>();
const PAYLOAD_WORD_COUNT: usize = PAYLOAD_BYTES / size_of::<u32>();
const PAYLOAD_END_WORD: usize = PAYLOAD_FIRST_WORD + PAYLOAD_WORD_COUNT;
const PAYLOAD: Range<usize> = PAYLOAD_FIRST_WORD..PAYLOAD_END_WORD;

const SOURCE_GUARD: u32 = 0xa5a5_a5a5;
const DESTINATION_GUARD: u32 = 0xb6b6_b6b6;
const FENCE_GUARD: u32 = 0xd3d3_d3d3;
const DESTINATION_POISON: u32 = 0xc9c9_c9c9;

/// Byte offsets from the arena base for accessing active device-owned words
/// through the caller's volatile and DMA synchronization primitives.
pub const GP_GET_OFFSET: usize =
    offset_of!(Arena, userd) + channel::USERD_GP_GET * size_of::<u32>();
pub const GP_PUT_OFFSET: usize =
    offset_of!(Arena, userd) + channel::USERD_GP_PUT * size_of::<u32>();
pub const FENCE_OFFSET: usize = offset_of!(Arena, fence) + PAYLOAD_OFFSET;

/// The device-visible DMA addresses needed to bind and check the arena.
/// The final three addresses refer to the payloads inside their guard pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Addresses {
    pub flush: u32,
    pub scratch_read: u32,
    pub scratch_write: u32,
    pub bar2_ramin: u32,
    pub bar2_root: u32,
    pub channel_ramin: u32,
    pub channel_root: u32,
    pub userd: u32,
    pub runlist: u32,
    pub source: u32,
    pub destination: u32,
    pub fence: u32,
}

/// Place this object in one physically contiguous, 4 KiB-aligned coherent
/// DMA region. While the GPU owns the region, access it through the
/// driver's DMA primitives and retain the allocation until quiescence.
#[repr(C, align(4096))]
pub struct Arena {
    flush: Page,
    scratch_read: Page,
    scratch_write: Page,
    bar2_ramin: Page,
    bar2_tables: vm::Tables,
    ce_method: [Page; METHOD_PAGES],
    channel_ramin: Page,
    channel_tables: vm::Tables,
    userd: Page,
    runlist: Page,
    ring: Page,
    push: Page,
    source: Page,
    destination: Page,
    fence: Page,
}

impl Arena {
    pub const ZERO: Self = Self {
        flush: [0; PAGE_WORDS],
        scratch_read: [0; PAGE_WORDS],
        scratch_write: [0; PAGE_WORDS],
        bar2_ramin: [0; PAGE_WORDS],
        bar2_tables: vm::Tables::ZERO,
        ce_method: [[0; PAGE_WORDS]; METHOD_PAGES],
        channel_ramin: [0; PAGE_WORDS],
        channel_tables: vm::Tables::ZERO,
        userd: [0; PAGE_WORDS],
        runlist: [0; PAGE_WORDS],
        ring: [0; PAGE_WORDS],
        push: [0; PAGE_WORDS],
        source: [0; PAGE_WORDS],
        destination: [0; PAGE_WORDS],
        fence: [0; PAGE_WORDS],
    };

    /// Build the fixed channel and stage its first GPFIFO entry in place.
    ///
    /// `base` is the arena's device-visible DMA base, with the entire object
    /// below 4 GiB. This requires exclusive CPU ownership. The subsequent
    /// device publication and GP_PUT update belong to the caller.
    pub fn prepare(&mut self, base: u32, token: u32) -> Option<Addresses> {
        if base == 0
            || !base.is_multiple_of(PAGE_SIZE as u32)
            || u64::from(base) + size_of::<Self>() as u64 > ADDRESS_SPACE_END
            || token == 0
        {
            return None;
        }

        let dma = |offset: usize| base + offset as u32;
        let addresses = Addresses {
            flush: dma(offset_of!(Self, flush)),
            scratch_read: dma(offset_of!(Self, scratch_read)),
            scratch_write: dma(offset_of!(Self, scratch_write)),
            bar2_ramin: dma(offset_of!(Self, bar2_ramin)),
            bar2_root: dma(offset_of!(Self, bar2_tables)),
            channel_ramin: dma(offset_of!(Self, channel_ramin)),
            channel_root: dma(offset_of!(Self, channel_tables)),
            userd: dma(offset_of!(Self, userd)),
            runlist: dma(offset_of!(Self, runlist)),
            source: dma(offset_of!(Self, source) + PAYLOAD_OFFSET),
            destination: dma(offset_of!(Self, destination) + PAYLOAD_OFFSET),
            fence: dma(FENCE_OFFSET),
        };

        let method_dma = dma(offset_of!(Self, ce_method));
        let bar2_mappings: [vm::Mapping; METHOD_PAGES] =
            core::array::from_fn(|index| vm::Mapping {
                va: u64::from(BAR2_METHOD_VA) + (index * PAGE_SIZE) as u64,
                pa: u64::from(method_dma) + (index * PAGE_SIZE) as u64,
            });
        let mapping = |va: u32, pa: u32| vm::Mapping {
            va: u64::from(va),
            pa: u64::from(pa),
        };
        let channel_mappings = [
            mapping(RING_VA, dma(offset_of!(Self, ring))),
            mapping(PUSH_VA, dma(offset_of!(Self, push))),
            mapping(SOURCE_VA, addresses.source - PAYLOAD_OFFSET as u32),
            mapping(
                DESTINATION_VA,
                addresses.destination - PAYLOAD_OFFSET as u32,
            ),
            mapping(FENCE_VA, addresses.fence - PAYLOAD_OFFSET as u32),
        ];
        if !self
            .bar2_tables
            .program(u64::from(addresses.bar2_root), &bar2_mappings)
            || !self
                .channel_tables
                .program(u64::from(addresses.channel_root), &channel_mappings)
        {
            return None;
        }

        self.bar2_ramin.fill(0);
        self.channel_ramin.fill(0);
        if !vm::program_ramin(
            &mut self.bar2_ramin,
            u64::from(addresses.bar2_root),
            BAR2_LIMIT,
        ) || !vm::program_ramin(
            &mut self.channel_ramin,
            u64::from(addresses.channel_root),
            CHANNEL_LIMIT,
        ) {
            return None;
        }

        self.flush.fill(0);
        self.scratch_read.fill(0);
        self.scratch_write.fill(0);
        for page in &mut self.ce_method {
            page.fill(0);
        }

        self.userd.fill(0);
        let config = channel::Channel {
            chid: 0,
            tsgid: 0,
            runqueue: 0,
            ramin_dma: addresses.channel_ramin,
            userd_dma: addresses.userd,
            gpfifo_va: RING_VA,
            ce_method_va: BAR2_METHOD_VA,
            ce_method_bytes: (METHOD_PAGES * PAGE_SIZE) as u32,
        };
        let runlist = config.configure(
            &mut self.channel_ramin,
            self.userd.first_chunk_mut::<{ channel::USERD_WORDS }>()?,
        )?;
        self.runlist.fill(0);
        self.runlist[..runlist.len()].copy_from_slice(&runlist);

        let stream = copy::linear_copy(
            SOURCE_VA + PAYLOAD_OFFSET as u32,
            DESTINATION_VA + PAYLOAD_OFFSET as u32,
            PAYLOAD_BYTES as u32,
            FENCE_VA + PAYLOAD_OFFSET as u32,
            token,
        )?;
        let descriptor = copy::gpfifo_entry(PUSH_VA, stream.len())?;
        self.ring.fill(0);
        self.ring[..descriptor.len()].copy_from_slice(&descriptor);
        self.push.fill(0);
        self.push[..stream.len()].copy_from_slice(&stream);

        self.source.fill(SOURCE_GUARD);
        for (index, word) in self.source[PAYLOAD].iter_mut().enumerate() {
            *word = data_word(token, index);
        }
        self.destination.fill(DESTINATION_GUARD);
        self.destination[PAYLOAD].fill(DESTINATION_POISON);
        self.fence.fill(FENCE_GUARD);
        self.fence[PAYLOAD_FIRST_WORD] = 0;
        Some(addresses)
    }

    /// Verify the exact source and destination data, fence token, and every
    /// guard word after the CPU owns the arena again and has acquired DMA.
    pub fn verify(&self, token: u32) -> bool {
        token != 0
            && u32::from_le(self.fence[PAYLOAD_FIRST_WORD]) == token
            && self.source[PAYLOAD]
                .iter()
                .zip(&self.destination[PAYLOAD])
                .enumerate()
                .all(|(index, (&source, &destination))| {
                    source == data_word(token, index) && destination == source
                })
            && has_guards(&self.source, PAYLOAD_END_WORD, SOURCE_GUARD)
            && has_guards(&self.destination, PAYLOAD_END_WORD, DESTINATION_GUARD)
            && has_guards(&self.fence, PAYLOAD_FIRST_WORD + 1, FENCE_GUARD)
    }
}

fn data_word(token: u32, index: usize) -> u32 {
    let index = index as u32;
    let mixed = token.rotate_left(index * 7) ^ index.wrapping_mul(0x9e37_79b9) ^ 0x1357_9bdf;
    (mixed & 0x7f7f_7f7f).to_le()
}

fn has_guards(page: &Page, end: usize, guard: u32) -> bool {
    page[..PAYLOAD_FIRST_WORD]
        .iter()
        .chain(&page[end..])
        .all(|&word| word == guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u32 = 0x9200_0000;
    const TOKEN: u32 = 0x1bca_0567;

    #[test]
    fn stages_contiguous_aligned_memory_and_one_unpublished_command() {
        assert_eq!(core::mem::align_of::<Arena>(), 4096);
        assert_eq!(size_of::<Arena>(), 0x1a000);
        let mut arena = Arena::ZERO;
        let addresses = arena.prepare(BASE, TOKEN).unwrap();
        assert_eq!(
            addresses,
            Addresses {
                flush: BASE,
                scratch_read: BASE + 0x1000,
                scratch_write: BASE + 0x2000,
                bar2_ramin: BASE + 0x3000,
                bar2_root: BASE + 0x4000,
                channel_ramin: BASE + 0xd000,
                channel_root: BASE + 0xe000,
                userd: BASE + 0x13000,
                runlist: BASE + 0x14000,
                source: BASE + 0x17080,
                destination: BASE + 0x18080,
                fence: BASE + 0x19080,
            }
        );
        assert_eq!(GP_GET_OFFSET, 0x13088);
        assert_eq!(GP_PUT_OFFSET, 0x1308c);
        assert_eq!(FENCE_OFFSET, 0x19080);
        assert_eq!(arena.userd[channel::USERD_GP_GET], 0);
        assert_eq!(arena.userd[channel::USERD_GP_PUT], 0);
        assert_eq!(
            arena.ring[..2],
            [
                PUSH_VA.to_le(),
                ((copy::COPY_WORD_COUNT as u32) << 10).to_le()
            ]
        );
        assert!(arena.ring[2..].iter().all(|&word| word == 0));
        assert_eq!(u32::from_le(arena.bar2_ramin[0x200 / 4]), 0x9200_4c06);
        assert_eq!(u32::from_le(arena.channel_ramin[0x200 / 4]), 0x9200_ec06);
        assert_eq!(u32::from_le(arena.channel_ramin[0x220 / 4]), BAR2_METHOD_VA);
    }

    #[test]
    fn rejects_invalid_arena_input_and_accepts_the_exact_upper_bound() {
        let mut arena = Arena::ZERO;
        let last_base = (ADDRESS_SPACE_END - size_of::<Arena>() as u64) as u32;
        assert!(arena.prepare(0, TOKEN).is_none());
        assert!(arena.prepare(BASE + 1, TOKEN).is_none());
        assert!(arena.prepare(BASE, 0).is_none());
        assert!(arena.prepare(last_base + 4096, TOKEN).is_none());
        assert_eq!(arena.prepare(last_base, TOKEN).unwrap().fence, 0xffff_f080);
    }

    #[test]
    fn verifies_only_the_expected_copy_and_intact_guards() {
        let mut arena = Arena::ZERO;
        arena.prepare(BASE, TOKEN).unwrap();
        assert!(!arena.verify(TOKEN));

        arena.destination[PAYLOAD].copy_from_slice(&arena.source[PAYLOAD]);
        assert!(!arena.verify(TOKEN));
        arena.fence[PAYLOAD_FIRST_WORD] = TOKEN.to_le();
        assert!(arena.verify(TOKEN));
        assert!(!arena.verify(0));
        assert!(!arena.verify(TOKEN ^ 1));

        arena.destination[PAYLOAD_END_WORD] ^= 1;
        assert!(!arena.verify(TOKEN));
        arena.destination[PAYLOAD_END_WORD] ^= 1;
        arena.fence[PAYLOAD_FIRST_WORD - 1] ^= 1;
        assert!(!arena.verify(TOKEN));
        arena.fence[PAYLOAD_FIRST_WORD - 1] ^= 1;
        arena.source[PAYLOAD_FIRST_WORD] ^= 1;
        arena.destination[PAYLOAD_FIRST_WORD] ^= 1;
        assert!(!arena.verify(TOKEN));

        arena.prepare(BASE, TOKEN).unwrap();
        assert!(!arena.verify(TOKEN));
        assert_eq!(arena.destination[PAYLOAD_FIRST_WORD], DESTINATION_POISON);
        assert_eq!(arena.fence[PAYLOAD_FIRST_WORD], 0);
        assert_eq!(arena.fence[PAYLOAD_FIRST_WORD - 1], FENCE_GUARD);
    }
}
