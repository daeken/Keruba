//! Coherent, small-page GV11B address spaces for graphics. This uses the
//! same version-2 address and PTE fields as `vm`, with a separate GR root.
//! The caller owns all backing and may modify it only while the GPU has
//! relinquished the VM. Publish the tables and invalidate the GPU TLB
//! before handing a new root or rebuilt mapping to hardware.

use super::{gr_buffers, gr_channel, render_vm, vm::PAGE_SIZE};
use core::mem::{offset_of, size_of};

const ADDRESS_END: u64 = 1 << 32;
const BLOCK_BYTES: u64 = 1 << 21;
const TABLE_ENTRIES: usize = PAGE_SIZE / size_of::<u64>();
const BLOCK_COUNT: usize = (ADDRESS_END / BLOCK_BYTES) as usize;
const PD0_ENTRIES: usize = TABLE_ENTRIES / 2;
const PD0_COUNT: usize = BLOCK_COUNT / PD0_ENTRIES;
const VOLATILE: u64 = 1 << 3;
const COHERENT: u64 = 2 << 1;
const PTE_VALID: u64 = 1;
const PTE_READ_ONLY: u64 = 1 << 6;
const PAGE_MASK: u64 = PAGE_SIZE as u64 - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

/// A page-aligned virtual interval backed by owned consecutive DMA pages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mapping {
    pub va: u64,
    pub pa: u64,
    pub bytes: usize,
    pub access: Access,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    ImageSize,
    Empty,
    Address,
    Overlap,
    LeafCapacity,
    Render(render_vm::Error),
}

/// A low-4-GiB root with storage for up to `LEAVES` separate 2 MiB regions.
/// Allocate it directly in coherent, physically contiguous memory. A partial
/// region still consumes one leaf page, and its unused PTEs remain invalid.
#[repr(C, align(4096))]
pub struct Tables<const LEAVES: usize> {
    pdb: [u64; TABLE_ENTRIES],
    pd2: [u64; TABLE_ENTRIES],
    pd1: [u64; TABLE_ENTRIES],
    pd0: [[[u64; 2]; PD0_ENTRIES]; PD0_COUNT],
    pt: [[u64; TABLE_ENTRIES]; LEAVES],
}

impl<const LEAVES: usize> Tables<LEAVES> {
    pub const ZERO: Self = Self {
        pdb: [0; TABLE_ENTRIES],
        pd2: [0; TABLE_ENTRIES],
        pd1: [0; TABLE_ENTRIES],
        pd0: [[[0; 2]; PD0_ENTRIES]; PD0_COUNT],
        pt: [[0; TABLE_ENTRIES]; LEAVES],
    };

    /// Replace an inactive address space, leaving the previous tables intact
    /// if the plan is rejected. DMA ranges cannot alias any table page or
    /// another mapping. `va_end` also bounds the inclusive RAMIN limit.
    pub fn program(&mut self, root_dma: u64, va_end: u64, ranges: &[Mapping]) -> Result<(), Error> {
        if ranges.is_empty() {
            return Err(Error::Empty);
        }
        if va_end == 0 || va_end > ADDRESS_END || va_end & PAGE_MASK != 0 {
            return Err(Error::Address);
        }
        let root_end = checked_end(root_dma, size_of::<Self>(), ADDRESS_END)?;
        // One bit per possible 2 MiB region, independent of input order.
        let mut blocks = [0u64; BLOCK_COUNT / 64];
        for (index, range) in ranges.iter().enumerate() {
            let vend = checked_end(range.va, range.bytes, va_end)?;
            let pend = checked_end(range.pa, range.bytes, ADDRESS_END)?;
            if overlap(range.pa, pend, root_dma, root_end)
                || ranges[..index].iter().any(|previous| {
                    overlap(
                        range.va,
                        vend,
                        previous.va,
                        previous.va + previous.bytes as u64,
                    ) || overlap(
                        range.pa,
                        pend,
                        previous.pa,
                        previous.pa + previous.bytes as u64,
                    )
                })
            {
                return Err(Error::Overlap);
            }
            for block in (range.va / BLOCK_BYTES)..=((vend - 1) / BLOCK_BYTES) {
                blocks[block as usize / 64] |= 1 << (block % 64);
            }
        }
        let leaves = blocks
            .iter()
            .map(|word| word.count_ones() as usize)
            .sum::<usize>();
        if leaves > LEAVES {
            return Err(Error::LeafCapacity);
        }

        self.pdb.fill(0);
        self.pd2.fill(0);
        self.pd1.fill(0);
        for directory in &mut self.pd0 {
            directory.fill([0; 2]);
        }
        for table in &mut self.pt {
            table.fill(0);
        }
        let pt_dma = root_dma + offset_of!(Self, pt) as u64;
        let pd0_dma = root_dma + offset_of!(Self, pd0) as u64;
        let mut leaf = 0;
        for (word, mut bits) in blocks.into_iter().enumerate() {
            while bits != 0 {
                let block = word * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let group = block / PD0_ENTRIES;
                self.pd1[group] = table_pointer(pd0_dma + (group * PAGE_SIZE) as u64);
                // Word zero is the big-page table pointer and remains invalid.
                self.pd0[group][block % PD0_ENTRIES][1] =
                    table_pointer(pt_dma + (leaf * PAGE_SIZE) as u64);
                leaf += 1;
            }
        }
        self.pd2[0] = table_pointer(root_dma + offset_of!(Self, pd1) as u64);
        self.pdb[0] = table_pointer(root_dma + offset_of!(Self, pd2) as u64);

        for range in ranges {
            let access = match range.access {
                Access::ReadOnly => PTE_READ_ONLY,
                Access::ReadWrite => 0,
            };
            for offset in (0..range.bytes).step_by(PAGE_SIZE) {
                let va = range.va + offset as u64;
                let block = (va / BLOCK_BYTES) as usize;
                let pde = u64::from_le(self.pd0[block / PD0_ENTRIES][block % PD0_ENTRIES][1]);
                let leaf = ((entry_address(pde) - pt_dma) / PAGE_SIZE as u64) as usize;
                let slot = (va as usize / PAGE_SIZE) % TABLE_ENTRIES;
                self.pt[leaf][slot] =
                    (coherent_address(range.pa + offset as u64) | PTE_VALID | access).to_le();
            }
        }
        Ok(())
    }
}

fn checked_end(start: u64, bytes: usize, limit: u64) -> Result<u64, Error> {
    if start == 0 || start & PAGE_MASK != 0 || bytes == 0 || !bytes.is_multiple_of(PAGE_SIZE) {
        return Err(Error::Address);
    }
    start
        .checked_add(bytes as u64)
        .filter(|&end| end <= limit)
        .ok_or(Error::Address)
}

const fn overlap(start: u64, end: u64, other: u64, other_end: u64) -> bool {
    start < other_end && other < end
}

const fn coherent_address(pa: u64) -> u64 {
    (pa >> 4) | COHERENT | VOLATILE
}

const fn table_pointer(pa: u64) -> u64 {
    coherent_address(pa).to_le()
}

const fn entry_address(entry: u64) -> u64 {
    (entry << 4) & !PAGE_MASK
}

pub const DEFAULT_IMAGE_CAPACITY: usize = 1024 * 1024;
pub const MAX_IMAGE_CAPACITY: usize = 2 * DEFAULT_IMAGE_CAPACITY;
pub const COMMAND_BYTES: usize = 16 * 1024;
pub const SURFACE_WIDTH: usize = 64;
pub const SURFACE_HEIGHT: usize = 64;
pub const SURFACE_BYTES: usize = SURFACE_WIDTH * SURFACE_HEIGHT * size_of::<u32>();
pub const SCRATCH_BYTES: usize = 64 * 1024;
/// Kernel-owned half of the render VM. The low bootstrap layout is translated
/// by this constant, including its initial unmapped space and guard pages.
pub const RENDER_BASE: u64 = 1 << 39;
const FIRST_LEAVES: usize = 4;
const PAGE_WORDS: usize = PAGE_SIZE / size_of::<u32>();
const SURFACE_CANARY: u32 = 0xa7d3_5e19;

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub root_dma: u64,
    pub va_end: u64,
    pub context: gr_channel::Context,
    pub gpfifo_va: u64,
    pub command_va: u64,
    pub fence_va: u64,
    pub surface_va: u64,
    pub scratch_va: u64,
}

/// Coherent storage for the fixed first GR address space. Place `ZERO` in
/// static BSS or a reserved, page-aligned physical arena. CPU fields are
/// directly addressable with `&raw mut` during ownership transitions.
#[repr(C, align(4096))]
pub struct FirstGr<const IMAGE_CAPACITY: usize = DEFAULT_IMAGE_CAPACITY> {
    tables: Tables<FIRST_LEAVES>,
    pub veid_header: [u8; PAGE_SIZE],
    pub bundle: [u8; gr_buffers::BUNDLE_BYTES],
    pub page_pool: [u8; gr_buffers::PAGE_POOL_BYTES],
    pub attributes: [u8; gr_buffers::ATTRIBUTES_BYTES],
    pub patch: [u8; gr_buffers::PATCH_BYTES],
    pub priv_access_map: [u8; gr_buffers::PRIV_ACCESS_MAP_BYTES],
    pub main: [u8; IMAGE_CAPACITY],
    pub golden: [u8; IMAGE_CAPACITY],
    pub gpfifo: [u32; PAGE_WORDS],
    pub command: [u32; COMMAND_BYTES / size_of::<u32>()],
    pub fence: [u32; PAGE_WORDS],
    surface_before: [u32; PAGE_WORDS],
    pub surface: [u32; SURFACE_BYTES / size_of::<u32>()],
    surface_after: [u32; PAGE_WORDS],
    pub scratch: [u32; SCRATCH_BYTES / size_of::<u32>()],
}

impl<const IMAGE_CAPACITY: usize> FirstGr<IMAGE_CAPACITY> {
    pub const ZERO: Self = {
        assert!(valid_capacity(IMAGE_CAPACITY));
        Self {
            tables: Tables::ZERO,
            veid_header: [0; PAGE_SIZE],
            bundle: [0; gr_buffers::BUNDLE_BYTES],
            page_pool: [0; gr_buffers::PAGE_POOL_BYTES],
            attributes: [0; gr_buffers::ATTRIBUTES_BYTES],
            patch: [0; gr_buffers::PATCH_BYTES],
            priv_access_map: [0; gr_buffers::PRIV_ACCESS_MAP_BYTES],
            main: [0; IMAGE_CAPACITY],
            golden: [0; IMAGE_CAPACITY],
            gpfifo: [0; PAGE_WORDS],
            command: [0; COMMAND_BYTES / size_of::<u32>()],
            fence: [0; PAGE_WORDS],
            surface_before: [0; PAGE_WORDS],
            surface: [0; SURFACE_BYTES / size_of::<u32>()],
            surface_after: [0; PAGE_WORDS],
            scratch: [0; SCRATCH_BYTES / size_of::<u32>()],
        }
    };

    /// Initialize the inactive GR mappings and clear the mapped backing in
    /// place. Pass the DMA address of the whole contiguous arena and the
    /// unrounded image size returned by FECS. Keep the arena pinned. The
    /// encoded context and ring VAs can go straight to `gr_channel`.
    pub fn prepare(&mut self, dma: u64, image_bytes: usize) -> Result<Layout, Error> {
        Self::validate_arena(dma, image_bytes)?;
        let layout = Self::layout(0, dma + offset_of!(Self, tables) as u64, image_bytes);
        self.tables
            .program(layout.root_dma, layout.va_end, &Self::mappings(dma, layout))?;
        self.clear_backing(image_bytes);
        Ok(layout)
    }

    pub(super) fn prepare_render(
        &mut self,
        dma: u64,
        image_bytes: usize,
        vm: &mut render_vm::RenderVm<'_>,
    ) -> Result<Layout, Error> {
        let layout = Self::map_render(dma, image_bytes, vm)?;
        self.clear_backing(image_bytes);
        Ok(layout)
    }

    /// Install the pinned arena into an inactive render VM, without accessing
    /// the arena itself. Reuse the original DMA base and queried image size
    /// when reinstalling. Caller owns the complete upper half, and the table
    /// pool must be physically disjoint from this arena and the channel.
    /// The static span (including guards) must initially fault. On failure,
    /// any new PTEs are withdrawn. Detached pool pages follow RenderVm's
    /// usual invalidation/recycling rules. Publish the new root and invalidate
    /// before allowing the GPU to access it.
    pub fn map_render(
        dma: u64,
        image_bytes: usize,
        vm: &mut render_vm::RenderVm<'_>,
    ) -> Result<Layout, Error> {
        Self::validate_arena(dma, image_bytes)?;
        let mut layout = Self::layout(RENDER_BASE, vm.root_dma(), image_bytes);
        let first_guard = layout.context.veid_header_va - PAGE_SIZE as u64;
        for va in (first_guard..layout.va_end).step_by(PAGE_SIZE) {
            if vm.entry(va).map_err(Error::Render)?
                != render_vm::Entry::Hole(render_vm::Hole::Fault)
            {
                return Err(Error::Render(render_vm::Error::Occupied));
            }
        }

        let mappings = Self::mappings(dma, layout);
        // Map short runs of consecutive pages without a heap allocation or
        // a stack array proportional to the backing size.
        let mut pages = [0u64; 32];
        for (index, mapping) in mappings.iter().enumerate() {
            let access = match mapping.access {
                Access::ReadOnly => render_vm::Access::ReadOnly,
                Access::ReadWrite => render_vm::Access::ReadWrite,
            };
            for offset in (0..mapping.bytes).step_by(pages.len() * PAGE_SIZE) {
                let count = pages.len().min((mapping.bytes - offset) / PAGE_SIZE);
                for (i, page) in pages[..count].iter_mut().enumerate() {
                    *page = mapping.pa + (offset + i * PAGE_SIZE) as u64;
                }
                if let Err(error) = vm.map(
                    mapping.va + offset as u64,
                    &pages[..count],
                    render_vm::Kind::PITCH,
                    access,
                ) {
                    for previous in &mappings[..index] {
                        vm.unmap(
                            previous.va,
                            previous.bytes / PAGE_SIZE,
                            render_vm::Hole::Fault,
                        )
                        .expect("previously mapped static range");
                    }
                    if offset != 0 {
                        vm.unmap(mapping.va, offset / PAGE_SIZE, render_vm::Hole::Fault)
                            .expect("previously mapped static prefix");
                    }
                    return Err(Error::Render(error));
                }
            }
        }
        layout.va_end = render_vm::VA_END;
        Ok(layout)
    }

    fn validate_arena(dma: u64, image_bytes: usize) -> Result<(), Error> {
        if !valid_capacity(IMAGE_CAPACITY)
            || image_bytes < gr_channel::FECS_HEADER_BYTES
            || image_bytes > IMAGE_CAPACITY
            || !image_bytes.is_multiple_of(size_of::<u32>())
        {
            return Err(Error::ImageSize);
        }
        checked_end(dma, size_of::<Self>(), ADDRESS_END)?;
        Ok(())
    }

    fn mappings(dma: u64, layout: Layout) -> [Mapping; 13] {
        let context = layout.context;
        let globals = context.globals;
        let pa = |offset: usize| dma + offset as u64;
        let mapping = |va, offset, bytes, access| Mapping {
            va,
            pa: pa(offset),
            bytes,
            access,
        };
        let image_map = context.image_bytes.next_multiple_of(PAGE_SIZE);
        use Access::{ReadOnly, ReadWrite};
        [
            mapping(
                context.veid_header_va,
                offset_of!(Self, veid_header),
                PAGE_SIZE,
                ReadWrite,
            ),
            mapping(
                globals.bundle,
                offset_of!(Self, bundle),
                gr_buffers::BUNDLE_BYTES,
                ReadWrite,
            ),
            mapping(
                globals.page_pool,
                offset_of!(Self, page_pool),
                gr_buffers::PAGE_POOL_BYTES,
                ReadWrite,
            ),
            mapping(
                globals.attributes,
                offset_of!(Self, attributes),
                gr_buffers::ATTRIBUTES_BYTES,
                ReadWrite,
            ),
            mapping(
                globals.patch,
                offset_of!(Self, patch),
                gr_buffers::PATCH_BYTES,
                ReadWrite,
            ),
            mapping(
                globals.priv_access_map,
                offset_of!(Self, priv_access_map),
                gr_buffers::PRIV_ACCESS_MAP_BYTES,
                ReadOnly,
            ),
            mapping(
                context.main_va,
                offset_of!(Self, main),
                image_map,
                ReadWrite,
            ),
            mapping(
                context.golden_va,
                offset_of!(Self, golden),
                image_map,
                ReadWrite,
            ),
            mapping(
                layout.gpfifo_va,
                offset_of!(Self, gpfifo),
                PAGE_SIZE,
                ReadOnly,
            ),
            mapping(
                layout.command_va,
                offset_of!(Self, command),
                COMMAND_BYTES,
                ReadOnly,
            ),
            mapping(
                layout.fence_va,
                offset_of!(Self, fence),
                PAGE_SIZE,
                ReadWrite,
            ),
            mapping(
                layout.surface_va,
                offset_of!(Self, surface),
                SURFACE_BYTES,
                ReadWrite,
            ),
            mapping(
                layout.scratch_va,
                offset_of!(Self, scratch),
                SCRATCH_BYTES,
                ReadWrite,
            ),
        ]
    }

    fn clear_backing(&mut self, image_bytes: usize) {
        let image_map = image_bytes.next_multiple_of(PAGE_SIZE);
        self.veid_header.fill(0);
        self.bundle.fill(0);
        self.page_pool.fill(0);
        self.attributes.fill(0);
        self.patch.fill(0);
        self.priv_access_map.fill(0);
        self.main[..image_map].fill(0);
        self.golden[..image_map].fill(0);
        self.gpfifo.fill(0);
        self.command.fill(0);
        self.fence.fill(0);
        self.surface_before.fill(SURFACE_CANARY);
        self.surface.fill(0);
        self.surface_after.fill(SURFACE_CANARY);
        self.scratch.fill(0);
    }

    /// Check the physically adjacent canaries after synchronizing CPU reads.
    /// The matching GPU virtual guard pages have no valid translations.
    pub fn surface_guards_intact(&self) -> bool {
        self.surface_before
            .iter()
            .chain(&self.surface_after)
            .all(|&word| word == SURFACE_CANARY)
    }

    fn layout(base: u64, root_dma: u64, image_bytes: usize) -> Layout {
        let page = PAGE_SIZE as u64;
        let veid_header_va = base + 0x20_0000 + page;
        let bundle = veid_header_va + page;
        let page_pool = bundle + gr_buffers::BUNDLE_BYTES as u64;
        let attributes = page_pool + gr_buffers::PAGE_POOL_BYTES as u64;
        let patch = attributes + gr_buffers::ATTRIBUTES_BYTES as u64;
        let priv_access_map = patch + gr_buffers::PATCH_BYTES as u64;
        let main_va = priv_access_map + gr_buffers::PRIV_ACCESS_MAP_BYTES as u64 + page;
        let golden_va = main_va + IMAGE_CAPACITY as u64 + page;
        let gpfifo_va = golden_va + IMAGE_CAPACITY as u64 + page;
        let command_va = gpfifo_va + 2 * page;
        let fence_va = command_va + COMMAND_BYTES as u64 + page;
        let surface_va = fence_va + 2 * page;
        let scratch_va = surface_va + SURFACE_BYTES as u64 + page;
        Layout {
            root_dma,
            va_end: scratch_va + SCRATCH_BYTES as u64 + page,
            context: gr_channel::Context {
                veid_header_va,
                main_va,
                golden_va,
                image_bytes,
                globals: gr_buffers::Addresses {
                    bundle,
                    page_pool,
                    attributes,
                    patch,
                    priv_access_map,
                },
            },
            gpfifo_va,
            command_va,
            fence_va,
            surface_va,
            scratch_va,
        }
    }
}

const fn valid_capacity(capacity: usize) -> bool {
    capacity >= PAGE_SIZE && capacity <= MAX_IMAGE_CAPACITY && capacity.is_multiple_of(PAGE_SIZE)
}

const _: () = assert!(size_of::<FirstGr<MAX_IMAGE_CAPACITY>>() < 7 * 1024 * 1024);

#[cfg(test)]
mod tests {
    use super::super::{channel, vm};
    use super::*;
    use std::sync::Mutex;

    const ROOT: u64 = 0x8800_0000;
    const PAGE: u64 = PAGE_SIZE as u64;

    fn map(va: u64, pa: u64, pages: usize) -> Mapping {
        Mapping {
            va,
            pa,
            bytes: pages * PAGE_SIZE,
            access: Access::ReadWrite,
        }
    }

    fn walk<const LEAVES: usize>(
        tables: &Tables<LEAVES>,
        dma: u64,
        va: u64,
    ) -> Option<(u64, Access)> {
        let group = ((va >> 29) & 7) as usize;
        if tables.pd1[group] == 0 {
            return None;
        }
        let directory = u64::from_le(tables.pd1[group]);
        assert_eq!(
            entry_address(directory),
            dma + offset_of!(Tables<LEAVES>, pd0) as u64 + group as u64 * PAGE
        );
        let block = ((va >> 21) & 255) as usize;
        assert_eq!(tables.pd0[group][block][0], 0);
        let pde = u64::from_le(tables.pd0[group][block][1]);
        if pde == 0 {
            return None;
        }
        let leaf =
            ((entry_address(pde) - dma - offset_of!(Tables<LEAVES>, pt) as u64) / PAGE) as usize;
        let slot = ((va >> 12) & 511) as usize;
        let pte = u64::from_le(tables.pt[leaf][slot]);
        if pte & PTE_VALID == 0 {
            return None;
        }
        let access = if pte & PTE_READ_ONLY != 0 {
            Access::ReadOnly
        } else {
            Access::ReadWrite
        };
        Some((entry_address(pte) + (va & PAGE_MASK), access))
    }

    #[test]
    fn range_mapper_crosses_both_page_table_boundaries_and_preserves_holes() {
        let mut tables = Tables::<3>::ZERO;
        let range = Mapping {
            access: Access::ReadOnly,
            ..map(0x1fff_f000, 0x9000_0000, 3)
        };
        let tail = map(0xffff_f000, 0xffff_f000, 1);
        tables.program(ROOT, ADDRESS_END, &[tail, range]).unwrap();
        assert_eq!(tables.pdb[0], table_pointer(ROOT + PAGE));
        assert_eq!(tables.pd2[0], table_pointer(ROOT + 2 * PAGE));
        assert_eq!(u64::from_le(tables.pt[0][511]), 0x0900_004d);
        for index in 0..3 {
            let va = range.va + index * PAGE + 0x36;
            let pa = range.pa + index * PAGE + 0x36;
            assert_eq!(walk(&tables, ROOT, va), Some((pa, Access::ReadOnly)));
        }
        assert_eq!(walk(&tables, ROOT, range.va - PAGE), None);
        assert_eq!(walk(&tables, ROOT, range.va + 3 * PAGE), None);
        assert_eq!(walk(&tables, ROOT, 0x6000_0000), None);
        assert_eq!(
            walk(&tables, ROOT, tail.va),
            Some((tail.pa, Access::ReadWrite))
        );
    }

    #[test]
    fn invalid_ranges_leave_the_existing_root_and_permissions_intact() {
        let mut tables = Tables::<1>::ZERO;
        let previous = map(0x20_0000, 0x9000_0000, 1);
        tables.program(ROOT, 0x80_0000, &[previous]).unwrap();
        assert_eq!(tables.program(ROOT, 0x80_0000, &[]), Err(Error::Empty));
        for (candidate, error) in [
            (map(0, 0x9001_0000, 1), Error::Address),
            (map(0x20_0001, 0x9001_0000, 1), Error::Address),
            (map(0x20_1000, 0xffff_f000, 2), Error::Address),
            (map(0x80_0000, 0x9001_0000, 1), Error::Address),
            (map(0x20_1000, ROOT + PAGE, 1), Error::Overlap),
            (map(0x20_0000, 0x9001_0000, 1), Error::Overlap),
            (map(0x20_1000, previous.pa, 1), Error::Overlap),
            (map(0x40_0000, 0x9001_0000, 1), Error::LeafCapacity),
        ] {
            assert_eq!(
                tables.program(ROOT, 0x80_0000, &[previous, candidate]),
                Err(error)
            );
            assert_eq!(
                walk(&tables, ROOT, previous.va),
                Some((previous.pa, Access::ReadWrite))
            );
            assert_eq!(walk(&tables, ROOT, previous.va + PAGE), None);
        }
        let replacement = map(0x40_0000, 0x9123_4000, 1);
        tables.program(ROOT, 0x80_0000, &[replacement]).unwrap();
        assert_eq!(walk(&tables, ROOT, previous.va), None);
        assert_eq!(
            walk(&tables, ROOT, replacement.va),
            Some((replacement.pa, Access::ReadWrite))
        );
    }

    // Retain static placement in tests too. Never construct this arena on a
    // stack and never use physical addresses as host CPU pointers.
    static ARENA: Mutex<FirstGr> = Mutex::new(FirstGr::ZERO);

    #[test]
    fn first_layout_uses_mapped_prefixes_and_unmapped_guards() {
        let mut arena = ARENA.lock().unwrap();
        let layout = arena.prepare(ROOT, 0x1280).unwrap();
        assert_eq!(layout.root_dma, ROOT);
        assert_eq!(layout.context.image_bytes, 0x1280);
        assert_eq!(size_of::<FirstGr>() % PAGE_SIZE, 0);
        assert_eq!(core::mem::align_of::<FirstGr>(), PAGE_SIZE);
        assert!(arena.surface_guards_intact());
        assert_eq!(
            offset_of!(FirstGr, surface_before) + PAGE_SIZE,
            offset_of!(FirstGr, surface)
        );
        assert_eq!(
            offset_of!(FirstGr, surface) + SURFACE_BYTES,
            offset_of!(FirstGr, surface_after)
        );
        for (va, offset, access) in [
            (
                layout.context.veid_header_va,
                offset_of!(FirstGr, veid_header),
                Access::ReadWrite,
            ),
            (
                layout.context.globals.patch,
                offset_of!(FirstGr, patch),
                Access::ReadWrite,
            ),
            (
                layout.command_va,
                offset_of!(FirstGr, command),
                Access::ReadOnly,
            ),
            (
                layout.fence_va,
                offset_of!(FirstGr, fence),
                Access::ReadWrite,
            ),
            (
                layout.surface_va,
                offset_of!(FirstGr, surface),
                Access::ReadWrite,
            ),
            (
                layout.context.globals.priv_access_map,
                offset_of!(FirstGr, priv_access_map),
                Access::ReadOnly,
            ),
            (
                layout.gpfifo_va,
                offset_of!(FirstGr, gpfifo),
                Access::ReadOnly,
            ),
            (
                layout.scratch_va,
                offset_of!(FirstGr, scratch),
                Access::ReadWrite,
            ),
        ] {
            assert_eq!(
                walk(&arena.tables, ROOT, va),
                Some((ROOT + offset as u64, access))
            );
        }
        for guard in [
            0,
            layout.context.veid_header_va - PAGE,
            layout.context.main_va + 2 * PAGE,
            layout.context.golden_va + 2 * PAGE,
            layout.gpfifo_va + PAGE,
            layout.command_va + COMMAND_BYTES as u64,
            layout.surface_va - PAGE,
            layout.surface_va + SURFACE_BYTES as u64,
            layout.va_end - PAGE,
        ] {
            assert_eq!(walk(&arena.tables, ROOT, guard), None);
        }
        arena.surface_after[0] = 0;
        assert!(!arena.surface_guards_intact());
    }

    #[test]
    fn render_bindings_translate_every_bootstrap_mapping_and_hole() {
        let mut arena = ARENA.lock().unwrap();
        let low = arena.prepare(ROOT, 0x37d00).unwrap();
        let mut pages: Vec<_> = (0..10).map(|_| render_vm::TablePage::ZERO).collect();
        let dma: [u64; 10] = core::array::from_fn(|i| 0x24_0000_0000 + i as u64 * PAGE);
        let mut slots = [render_vm::Slot::EMPTY; 10];
        let mut vm = render_vm::RenderVm::new(&mut pages, &dma, &mut slots).unwrap();
        // A client mapping outside the static span survives installation.
        vm.map(
            low.command_va,
            &[0x98765000],
            render_vm::Kind::PITCH,
            render_vm::Access::ReadWrite,
        )
        .unwrap();
        let high =
            FirstGr::<DEFAULT_IMAGE_CAPACITY>::map_render(ROOT, low.context.image_bytes, &mut vm)
                .unwrap();
        assert_eq!((high.root_dma, high.va_end), (dma[0], 1 << 40));
        assert_eq!(high.context.image_bytes, low.context.image_bytes);
        assert_eq!(high.gpfifo_va, RENDER_BASE + low.gpfifo_va);

        for va in (0..low.va_end).step_by(PAGE_SIZE) {
            let expected = match walk(&arena.tables, ROOT, va) {
                None => render_vm::Entry::Hole(render_vm::Hole::Fault),
                Some((dma, access)) => render_vm::Entry::Mapped {
                    dma,
                    kind: render_vm::Kind::PITCH,
                    access: match access {
                        Access::ReadOnly => render_vm::Access::ReadOnly,
                        Access::ReadWrite => render_vm::Access::ReadWrite,
                    },
                },
            };
            assert_eq!(vm.entry(RENDER_BASE + va).unwrap(), expected, "VA {va:#x}");
        }
        assert!(matches!(
            vm.entry(low.command_va),
            Ok(render_vm::Entry::Mapped {
                dma: 0x98765000,
                ..
            })
        ));
    }

    #[test]
    fn render_failure_withdraws_partial_bindings_and_preserves_guards() {
        type Arena = FirstGr<DEFAULT_IMAGE_CAPACITY>;
        let mut pages: Vec<_> = (0..5).map(|_| render_vm::TablePage::ZERO).collect();
        let dma = core::array::from_fn::<_, 5, _>(|i| 0x24_0000_0000 + i as u64 * PAGE);
        let mut slots = [render_vm::Slot::EMPTY; 5];
        let mut vm = render_vm::RenderVm::new(&mut pages, &dma, &mut slots).unwrap();
        let canonical = Arena::layout(RENDER_BASE, dma[0], DEFAULT_IMAGE_CAPACITY);
        let guard = canonical.surface_va - PAGE;
        vm.reserve_sparse(guard, 1).unwrap();
        assert_eq!(
            Arena::map_render(ROOT, DEFAULT_IMAGE_CAPACITY, &mut vm).unwrap_err(),
            Error::Render(render_vm::Error::Occupied)
        );
        assert_eq!(
            vm.entry(guard).unwrap(),
            render_vm::Entry::Hole(render_vm::Hole::Sparse)
        );
        vm.unmap(guard, 1, render_vm::Hole::Fault).unwrap();
        vm.recycle_after_invalidate();
        // Five pages allow the first leaf but not the second.
        assert_eq!(
            Arena::map_render(ROOT, DEFAULT_IMAGE_CAPACITY, &mut vm).unwrap_err(),
            Error::Render(render_vm::Error::Exhausted)
        );
        for va in (canonical.context.veid_header_va..canonical.va_end).step_by(PAGE_SIZE) {
            assert_eq!(
                vm.entry(va).unwrap(),
                render_vm::Entry::Hole(render_vm::Hole::Fault)
            );
        }
    }

    #[test]
    fn arena_layout_configures_existing_ramin_and_gr_channel_without_translation() {
        let mut arena = ARENA.lock().unwrap();
        let layout = arena.prepare(ROOT, DEFAULT_IMAGE_CAPACITY).unwrap();
        let mut ramin = [0; channel::RAMIN_WORDS];
        let mut userd = [0; channel::USERD_WORDS];
        assert!(vm::program_ramin(
            &mut ramin,
            layout.root_dma,
            layout.va_end - 1
        ));
        let request = gr_channel::Channel {
            chid: 0,
            tsgid: 0,
            ramin_dma: 0x8000_0000,
            userd_dma: 0x8000_1000,
            gpfifo_va: layout.gpfifo_va,
            method_bar2_va: 0x10000,
            pce_mask: 3,
            acquire_timeout_ms: gr_channel::XAVIER_WATCHDOG_MS,
        };
        assert!(
            request
                .configure(
                    layout.context,
                    layout.va_end,
                    &mut ramin,
                    &mut userd,
                    arena.veid_header.first_chunk_mut().unwrap()
                )
                .is_ok()
        );
        assert!(
            walk(
                &arena.tables,
                ROOT,
                layout.context.main_va + DEFAULT_IMAGE_CAPACITY as u64 - PAGE
            )
            .is_some()
        );
        assert_eq!(
            walk(
                &arena.tables,
                ROOT,
                layout.context.main_va + DEFAULT_IMAGE_CAPACITY as u64
            ),
            None
        );
    }

    #[test]
    fn arena_rejects_invalid_image_and_dma_extents_before_clearing_data() {
        let mut arena = ARENA.lock().unwrap();
        let layout = arena.prepare(ROOT, 0x1000).unwrap();
        arena.command[0] = 0x1122;
        assert_eq!(arena.prepare(ROOT, 0xff).unwrap_err(), Error::ImageSize);
        assert_eq!(
            arena.prepare(ROOT, DEFAULT_IMAGE_CAPACITY + 4).unwrap_err(),
            Error::ImageSize
        );
        assert_eq!(
            arena.prepare(ADDRESS_END - PAGE, 0x1000).unwrap_err(),
            Error::Address
        );
        assert_eq!(arena.command[0], 0x1122);
        assert!(walk(&arena.tables, ROOT, layout.command_va).is_some());
    }

    #[test]
    fn configurable_maximum_images_fit_the_static_layout() {
        static LARGE: Mutex<FirstGr<MAX_IMAGE_CAPACITY>> = Mutex::new(FirstGr::ZERO);
        let mut arena = LARGE.lock().unwrap();
        let layout = arena.prepare(ROOT, MAX_IMAGE_CAPACITY).unwrap();
        assert_eq!(size_of::<FirstGr<MAX_IMAGE_CAPACITY>>(), 0x553000);
        for start in [layout.context.main_va, layout.context.golden_va] {
            let guard = start + MAX_IMAGE_CAPACITY as u64;
            assert!(walk(&arena.tables, ROOT, guard - PAGE).is_some());
            assert_eq!(walk(&arena.tables, ROOT, guard), None);
        }
        assert!(walk(&arena.tables, ROOT, layout.va_end - 2 * PAGE).is_some());
        assert_eq!(walk(&arena.tables, ROOT, layout.va_end - PAGE), None);
    }
}
