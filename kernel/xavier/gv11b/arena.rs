//! Pinned coherent memory for the GV11B copy channel.

use super::{channel, copy, paint, vm};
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
#[cfg(any(test, keruba_gv11b_gr))]
pub const GR_METHOD_VA: u32 = BAR2_METHOD_VA + (METHOD_PAGES as u32) * 4096;
// Six pairs shared by Nouveau (one per VM) and Tegra (three per VM).
pub const GR_STREAMS: usize = 12;
const BAR2_PAGES: usize = METHOD_PAGES + GR_STREAMS * cfg!(any(test, keruba_gv11b_gr)) as usize;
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

const STREAM_PAGES: usize = 32;
const BACKGROUND: u32 = 0x1829_3a4b;
const AQUA: u32 = 0xffbd_e842;
const AMBER: u32 = 0xff35_b8f9;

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
    surface_tables: vm::SurfaceTables,
    stream: [u32; STREAM_PAGES * PAGE_WORDS],
    swatch: Page,
    #[cfg(any(test, feature = "xavier-kms"))]
    source_tables: vm::SourceTables,
    #[cfg(any(test, keruba_gv11b_gr))]
    gr_method: [Page; GR_STREAMS],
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
        surface_tables: vm::SurfaceTables::ZERO,
        stream: [0; STREAM_PAGES * PAGE_WORDS],
        swatch: [0; PAGE_WORDS],
        #[cfg(any(test, feature = "xavier-kms"))]
        source_tables: vm::SourceTables::ZERO,
        #[cfg(any(test, keruba_gv11b_gr))]
        gr_method: [[0; PAGE_WORDS]; GR_STREAMS],
    };

    /// # Safety
    /// The two selected GR streams must be withdrawn and DMA synchronized.
    /// CE2 owns different pages. Do not borrow its live arena as a whole.
    #[cfg(any(test, keruba_gv11b_gr))]
    pub unsafe fn clear_gr_methods(arena: *mut Self, client: usize) {
        assert!(client < GR_STREAMS / 2);
        unsafe {
            let first = (&raw mut (*arena).gr_method).cast::<Page>().add(2 * client);
            first.write_bytes(0, 2);
        }
    }

    /// # Safety
    /// This GR stream has been withdrawn and DMA synchronized. No
    /// neighbor or live CE2 page is accessed.
    #[cfg(any(test, keruba_gv11b_gr))]
    pub unsafe fn clear_gr_method(arena: *mut Self, stream: usize) {
        unsafe {
            Self::gr_method_page(arena, stream).write_bytes(0, 1);
        }
    }

    /// # Safety
    /// The arena is pinned. The caller withdraws and synchronizes this
    /// stream before accessing its method page and holds no alias to it.
    /// Keep raw field projection so CE2 can still own its separate pages.
    #[cfg(any(test, keruba_gv11b_gr))]
    pub unsafe fn gr_method_page(arena: *mut Self, stream: usize) -> *mut [u8; PAGE_SIZE] {
        assert!(stream < GR_STREAMS);
        unsafe {
            (&raw mut (*arena).gr_method)
                .cast::<Page>()
                .add(stream)
                .cast()
        }
    }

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
        let bar2_mappings: [vm::Mapping; BAR2_PAGES] = core::array::from_fn(|index| {
            // Each GR RAMIN owns a private BAR2 method page alongside CE2.
            #[cfg(any(test, keruba_gv11b_gr))]
            if index >= METHOD_PAGES {
                let offset = (index - METHOD_PAGES) * PAGE_SIZE;
                return vm::Mapping {
                    va: u64::from(GR_METHOD_VA) + offset as u64,
                    pa: dma(offset_of!(Self, gr_method) + offset).into(),
                };
            }
            vm::Mapping {
                va: u64::from(BAR2_METHOD_VA) + (index * PAGE_SIZE) as u64,
                pa: u64::from(method_dma) + (index * PAGE_SIZE) as u64,
            }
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

        #[cfg(any(test, keruba_gv11b_gr))]
        self.gr_method.fill([0; PAGE_WORDS]);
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

    /// Attach a pitch-linear target to an inactive, freshly prepared arena.
    /// Only the kernel supplies a physical address and a command producer.
    fn paint(
        &mut self,
        dma: Addresses,
        dst: u32,
        width: u32,
        height: u32,
        draw: impl FnOnce(&mut paint::Batch<'_>) -> Option<()>,
    ) -> Option<usize> {
        let surface = paint::Surface::new(
            vm::FRAMEBUFFER_VA as u32,
            width,
            height,
            width.checked_mul(4)?,
        )?;
        let bytes = u64::from(width) * u64::from(height) * 4;
        if !bytes.is_multiple_of(PAGE_SIZE as u64) {
            return None;
        }
        let frame = vm::DmaRange {
            pa: dst.into(),
            pages: bytes as usize / PAGE_SIZE,
        };
        let start = u64::from(dma.flush);
        let push = vm::DmaRange {
            pa: start + offset_of!(Self, stream) as u64,
            pages: STREAM_PAGES,
        };
        let mut commands = paint::Batch::begin(&mut self.stream, surface)?;
        draw(&mut commands)?;
        let length = commands.finish(self.push[..copy::COPY_WORD_COUNT].try_into().ok()?)?;
        let entry = copy::gpfifo_entry(vm::PUSHBUFFER_VA as u32, length)?;
        let root = u64::from(dma.channel_root);
        if !self.surface_tables.program(
            &mut self.channel_tables,
            root,
            start + offset_of!(Self, surface_tables) as u64,
            push,
            frame,
        ) || !vm::program_ramin(
            &mut self.channel_ramin,
            root,
            vm::FRAMEBUFFER_VA + bytes - 1,
        ) {
            return None;
        }
        self.ring[..2].copy_from_slice(&entry);
        Some(length)
    }

    /// The caller supplies the exact page-aligned boot framebuffer
    /// previously validated against the physical display handoff.
    #[cfg(any(test, feature = "xavier-hdmi-test", feature = "xavier-kms"))]
    pub fn display(
        &mut self,
        dma: Addresses,
        dst: u32,
        draw: impl FnOnce(&mut paint::Batch<'_>) -> Option<()>,
    ) -> Option<usize> {
        let start = u64::from(dma.flush);
        let target = u64::from(dst);
        let bytes = 1920 * 1080 * 4;
        if target == 0 || (target < start + size_of::<Self>() as u64 && start < target + bytes) {
            return None;
        }
        self.paint(dma, dst, 1920, 1080, draw)
    }

    /// The upload pages are allocated once by the driver. They remain
    /// pinned and read-only to the device for the duration of the job.
    #[cfg(any(test, feature = "xavier-kms"))]
    pub fn blit(&mut self, dma: Addresses, dst: u32, pages: &[u64]) -> Option<usize> {
        const BYTES: u64 = 1920 * 1080 * 4;
        let start = u64::from(dma.flush);
        let arena = start..start + size_of::<Self>() as u64;
        let surface = u64::from(dst)..u64::from(dst) + BYTES;
        if pages.len() != BYTES as usize / PAGE_SIZE
            || pages
                .iter()
                .any(|pa| arena.contains(pa) || surface.contains(pa))
        {
            return None;
        }
        let count = self.display(dma, dst, |batch| batch.blit(vm::SOURCE_VA as u32))?;
        let root = u64::from(dma.channel_root);
        if !self.source_tables.program(
            &mut self.channel_tables,
            root,
            start + offset_of!(Self, source_tables) as u64,
            pages,
        ) || !vm::program_ramin(&mut self.channel_ramin, root, vm::SOURCE_VA + BYTES - 1)
        {
            return None;
        }
        // Prepare all packets before publication. Keep a distinct release
        // value for each slot, including the 127 -> 0 wrap. One job at a
        // time, so only a change from the last completed value can retire.
        let tail = count.checked_sub(copy::COPY_WORD_COUNT)?;
        let token_index = tail + copy::SEMAPHORE_PAYLOAD;
        let seed = u32::from_le(self.stream[token_index]);
        if seed & 1 == 0 || count.checked_mul(channel::GPFIFO_ENTRIES)? > self.stream.len() {
            return None;
        }
        for slot in 1..channel::GPFIFO_ENTRIES {
            let word = slot * count;
            let addr = (vm::PUSHBUFFER_VA as u32).checked_add(u32::try_from(4 * word).ok()?)?;
            let entry = copy::gpfifo_entry(addr, count)?;
            self.stream.copy_within(..count, word);
            self.stream[word + token_index] =
                super::cursor::Cursor::token(seed, slot as u32).to_le();
            self.ring[2 * slot..2 * slot + 2].copy_from_slice(&entry);
        }
        Some(count)
    }

    /// Two overlapping clears. Widths deliberately differ from the pitch.
    pub fn swatches(&mut self, dma: Addresses) -> Option<usize> {
        self.swatch.fill(BACKGROUND.to_le());
        self.paint(
            dma,
            dma.flush.checked_add(offset_of!(Self, swatch) as u32)?,
            32,
            32,
            |batch| {
                batch.fill(3, 4, 23, 19, AQUA)?;
                batch.fill(11, 12, 17, 13, AMBER)
            },
        )
    }

    /// Independent, full-surface comparison including every untouched word.
    pub fn check_swatches(&self) -> bool {
        self.swatch.iter().enumerate().all(|(i, pixel)| {
            let (x, y) = (i % 32, i / 32);
            let expected = if (11..28).contains(&x) && (12..25).contains(&y) {
                AMBER
            } else if (3..26).contains(&x) && (4..23).contains(&y) {
                AQUA
            } else {
                BACKGROUND
            };
            u32::from_le(*pixel) == expected
        })
    }

    /// Verify the exact source and destination data, fence token, and every
    /// guard word after the CPU owns the arena again and has acquired DMA.
    pub fn verify(&self, token: u32) -> bool {
        self.verify_last(token, token)
    }

    pub fn verify_last(&self, token: u32, last: u32) -> bool {
        last != 0 && self.verify_contents(token, Some(last))
    }

    /// A render-only session powers CE2 with an unpublished copy ring.
    /// Verify that even the payload and fence are still in their initial
    /// state. In particular a zero fence cannot complete a submitted copy.
    pub fn verify_idle(&self, token: u32) -> bool {
        self.verify_contents(token, None)
    }

    fn verify_contents(&self, token: u32, completed: Option<u32>) -> bool {
        token != 0
            && u32::from_le(self.fence[PAYLOAD_FIRST_WORD]) == completed.unwrap_or(0)
            && self.source[PAYLOAD]
                .iter()
                .zip(&self.destination[PAYLOAD])
                .enumerate()
                .all(|(index, (&source, &destination))| {
                    source == data_word(token, index)
                        && destination
                            == if completed.is_some() {
                                source
                            } else {
                                DESTINATION_POISON
                            }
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
    fn blit_uses_byte_pitch_read_only_scatter_and_one_guarded_fence() {
        let mut arena = Arena::ZERO;
        let dst = 0xa06a_a000;
        let mut pages: Vec<_> = (0..2025).map(|i| 0x8_0000_0000 + i * 8192u64).collect();
        let dma = arena.prepare(BASE, TOKEN).unwrap();
        assert_eq!(arena.blit(dma, dst, &pages), Some(28));
        assert_eq!(
            &arena.stream[..13],
            &[
                0x20018000, 0xc3b5, 0x20088100, 0, 0xc00000, 0, 0x400000, 7680, 7680, 7680, 1080,
                0x200180c0, 0x386,
            ]
        );
        assert_eq!(&arena.stream[13..28], &arena.push[2..copy::COPY_WORD_COUNT]);
        let mut seen = std::collections::BTreeSet::new();
        for slot in 0..channel::GPFIFO_ENTRIES {
            let address = vm::PUSHBUFFER_VA as u32 + slot as u32 * 28 * 4;
            assert_eq!(
                arena.ring[2 * slot..2 * slot + 2],
                copy::gpfifo_entry(address, 28).unwrap()
            );
            let packet = &arena.stream[slot * 28..slot * 28 + 28];
            assert_eq!(packet[..16], arena.stream[..16]);
            assert_eq!(packet[17..], arena.stream[17..28]);
            assert!(seen.insert(packet[16]));
            assert_eq!(packet[16], TOKEN ^ (slot as u32 * 2));
        }
        assert_eq!(arena.userd[channel::USERD_GP_PUT], 0);
        assert!(
            arena.ring[2 * channel::GPFIFO_ENTRIES..]
                .iter()
                .all(|&x| x == 0)
        );
        assert!(arena.channel_ramin.contains(&0x013e_8fff));
        let dma = arena.prepare(BASE, TOKEN).unwrap();
        assert_eq!(arena.blit(dma, dst, &pages[..2024]), None);
        for bad in [u64::from(dst), BASE.into(), 1, 1u64 << 36] {
            pages[2024] = bad;
            let dma = arena.prepare(BASE, TOKEN).unwrap();
            assert_eq!(arena.blit(dma, dst, &pages), None);
        }
    }

    #[test]
    fn stages_contiguous_aligned_memory_and_one_unpublished_command() {
        assert_eq!(core::mem::align_of::<Arena>(), 4096);
        assert_eq!(
            size_of::<Arena>(),
            0x40000 + vm::SOURCE_TABLES_SIZE + PAGE_SIZE * GR_STREAMS
        );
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
    fn sibling_method_state_moves_without_changing_adjacent_pages_or_ce2() {
        let mut arena = Arena::ZERO;
        let _dma = arena.prepare(BASE, TOKEN).unwrap();
        let before = arena.ce_method;
        for (i, page) in arena.gr_method.iter_mut().enumerate() {
            for (word, value) in page.iter_mut().enumerate() {
                *value = (i * PAGE_WORDS + word) as u32;
            }
        }
        let original = arena.gr_method;
        let to = GR_STREAMS - 1;
        unsafe {
            let saved = Arena::gr_method_page(&raw mut arena, 0).read();
            Arena::gr_method_page(&raw mut arena, to).write(saved);
        }
        assert_eq!(arena.gr_method[to], original[0]);
        assert_eq!(arena.gr_method[..to], original[..to]);
        assert_eq!(arena.ce_method, before);
    }

    #[test]
    fn recycling_one_render_pair_preserves_other_method_buffers_and_ce2() {
        let mut arena = Arena::ZERO;
        let _dma = arena.prepare(BASE, TOKEN).unwrap();
        arena.ce_method[0][3] = 0xab;
        for (i, page) in arena.gr_method.iter_mut().enumerate() {
            page.fill(i as u32 + 1);
        }
        unsafe {
            Arena::clear_gr_methods(&raw mut arena, 0);
        }
        assert!(arena.gr_method[..2].iter().flatten().all(|&v| v == 0));
        assert_eq!(arena.gr_method[2][PAGE_WORDS - 1], 3);
        assert_eq!(arena.gr_method[3][0], 4);
        unsafe {
            Arena::clear_gr_method(&raw mut arena, GR_STREAMS - 1);
        }
        for (i, page) in arena.gr_method.iter().enumerate().skip(2) {
            let expected = if i == GR_STREAMS - 1 { 0 } else { i as u32 + 1 };
            assert!(page.iter().all(|&word| word == expected));
        }
        assert_eq!(arena.ce_method[0][3], 0xab);
    }

    #[test]
    fn color_batch_precedes_one_guarded_copy_and_one_release() {
        let mut arena = Arena::ZERO;
        let a = arena.prepare(BASE, TOKEN).unwrap();
        let words = arena.swatches(a).unwrap();
        assert_eq!(words, 41);
        assert_eq!(arena.ring[..2], [0x20_0000, 41 << 10]);
        assert_eq!(arena.channel_ramin[0x208 / 4], 0x400fff);
        assert!(!arena.check_swatches());
        for y in 4..23 {
            arena.swatch[y * 32 + 3..y * 32 + 26].fill(AQUA.to_le());
        }
        assert!(!arena.check_swatches());
        for y in 12..25 {
            arena.swatch[y * 32 + 11..y * 32 + 28].fill(AMBER.to_le());
        }
        assert!(arena.check_swatches());
        arena.swatch[1023] ^= 1;
        assert!(!arena.check_swatches());
        assert!(arena.swatches(a).is_none());
    }

    #[test]
    fn rejects_invalid_arena_input_and_accepts_the_exact_upper_bound() {
        let mut arena = Arena::ZERO;
        let last_base = (ADDRESS_SPACE_END - size_of::<Arena>() as u64) as u32;
        assert!(arena.prepare(0, TOKEN).is_none());
        assert!(arena.prepare(BASE + 1, TOKEN).is_none());
        assert!(arena.prepare(BASE, 0).is_none());
        assert!(arena.prepare(last_base + 4096, TOKEN).is_none());
        let dma = arena.prepare(last_base, TOKEN).unwrap();
        assert_eq!(dma.fence, 0xfffc_9080);
        assert_eq!(last_base + offset_of!(Arena, swatch) as u32, 0xfffe_f000);
        assert_eq!(last_base + offset_of!(Arena, gr_method) as u32, 0xffff_4000);
        assert_eq!(arena.swatches(dma), Some(41));
    }

    #[test]
    fn verifies_only_the_expected_copy_and_intact_guards() {
        let mut arena = Arena::ZERO;
        arena.prepare(BASE, TOKEN).unwrap();
        assert!(!arena.verify(TOKEN));
        assert!(arena.verify_idle(TOKEN));
        assert!(!arena.verify_idle(TOKEN ^ 1));
        assert!(!arena.verify_last(TOKEN, 0));
        arena.fence[PAYLOAD_FIRST_WORD] = 1;
        assert!(!arena.verify_idle(TOKEN));
        arena.fence[PAYLOAD_FIRST_WORD] = 0;

        arena.destination[PAYLOAD].copy_from_slice(&arena.source[PAYLOAD]);
        assert!(!arena.verify(TOKEN));
        arena.fence[PAYLOAD_FIRST_WORD] = TOKEN.to_le();
        assert!(arena.verify(TOKEN));
        assert!(!arena.verify_idle(TOKEN));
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
