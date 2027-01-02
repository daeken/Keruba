// Coherent 4 KiB GV11B mappings for a single copy-engine or BAR2 address space.
//
// Nouveau's Volta layout, memory apertures, and version-2 page-table fields:
// https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgv100.c
// https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgp100.c
// https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgf100.c
// R32 GV11B coherent PTE aperture and read-only bit:
// https://github.com/OE4T/linux-nvgpu/blob/cd26a9e24802bf0c6be4c9d7faa112906c1b8977/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_gmmu_gv11b.h#L279-L294
// GV11B uses the GP10B GMMU levels. PTE physical bits [35:12] occupy
// low-word bits [31:8], including physical addresses above 4 GiB.
// https://github.com/OE4T/linux-nvgpu/blob/cd26a9e24802bf0c6be4c9d7faa112906c1b8977/drivers/gpu/nvgpu/gv11b/hal_gv11b.c#L690
// https://github.com/OE4T/linux-nvgpu/blob/cd26a9e24802bf0c6be4c9d7faa112906c1b8977/drivers/gpu/nvgpu/gp10b/mm_gp10b.c#L213-L245

use core::ops::Range;

pub const PAGE_SIZE: usize = 4096;
pub const TABLES_SIZE: usize = 5 * PAGE_SIZE;
// Four CE method pages and the twelve GR method pages fit one BAR2 leaf.
pub const MAX_MAPPINGS: usize = 16;
pub const SURFACE_TABLES_SIZE: usize = 5 * PAGE_SIZE;
#[cfg(any(test, feature = "xavier-kms"))]
pub const SOURCE_TABLES_SIZE: usize = 4 * PAGE_SIZE;
pub const PUSHBUFFER_VA: u64 = 0x0020_0000;
pub const FRAMEBUFFER_VA: u64 = 0x0040_0000;
#[cfg(any(test, feature = "xavier-kms"))]
pub const SOURCE_VA: u64 = 0x00c0_0000;

const ADDRESS_SPACE_END: u64 = 1 << 32;
#[cfg(any(test, feature = "xavier-kms"))]
const DMA_ADDRESS_END: u64 = 1 << 36;
#[cfg(any(test, feature = "xavier-kms"))]
const SOURCE_DMA_START: u64 = 0x8000_0000;
const PAGE_MASK: u64 = PAGE_SIZE as u64 - 1;
const COHERENT_SYSTEM: u64 = 2;
const PTE_VALID: u64 = 1;
const PTE_READ_ONLY: u64 = 1 << 6;
const VOLATILE: u64 = 1 << 3;
const TABLE_ENTRIES: usize = PAGE_SIZE / 8;
const LEAF_BLOCK_SHIFT: u32 = 21;
const MAX_PUSHBUFFER_PAGES: usize = 32;
const MAX_FRAMEBUFFER_PAGES: usize = 2025;

#[derive(Clone, Copy)]
pub struct Mapping {
    /// A page-aligned GPU virtual address.
    pub va: u64,
    /// The device-visible DMA address of an owned coherent backing page.
    pub pa: u64,
}

/// Five consecutive GPU page-table pages. Place these directly in pinned DMA
/// memory and publish them before the GPU consumes the root.
#[repr(C, align(4096))]
pub struct Tables {
    pdb: [u64; TABLE_ENTRIES],
    pd2: [u64; TABLE_ENTRIES],
    pd1: [u64; TABLE_ENTRIES],
    pd0: [[u64; 2]; TABLE_ENTRIES / 2],
    pt: [u64; TABLE_ENTRIES],
}

impl Tables {
    pub const ZERO: Self = Self {
        pdb: [0; TABLE_ENTRIES],
        pd2: [0; TABLE_ENTRIES],
        pd1: [0; TABLE_ENTRIES],
        pd0: [[0; 2]; TABLE_ENTRIES / 2],
        pt: [0; TABLE_ENTRIES],
    };

    /// Build a fixed mapping set entirely inside one 2 MiB GPU VA block.
    ///
    /// `tables_pa` is the DMA address of this contiguous five-page object.
    /// Mapped pages cannot alias one another or any page of this object.
    /// A rejected mapping leaves the tables intact. The caller owns the
    /// backing memory and is responsible for GPU synchronization.
    pub fn program(&mut self, tables_pa: u64, mappings: &[Mapping]) -> bool {
        let Some(first) = mappings.first() else {
            return false;
        };
        if !valid_table_address(tables_pa) || mappings.len() > MAX_MAPPINGS {
            return false;
        }

        let block = first.va >> LEAF_BLOCK_SHIFT;
        let tables_end = tables_pa + TABLES_SIZE as u64;
        for (index, page) in mappings.iter().enumerate() {
            if !valid_page_address(page.va)
                || !valid_page_address(page.pa)
                || page.va >> LEAF_BLOCK_SHIFT != block
                || (tables_pa..tables_end).contains(&page.pa)
                || mappings[..index]
                    .iter()
                    .any(|prev| prev.va == page.va || prev.pa == page.pa)
            {
                return false;
            }
        }

        self.pdb.fill(0);
        self.pd2.fill(0);
        self.pd1.fill(0);
        self.pd0.fill([0; 2]);
        self.pt.fill(0);

        for page in mappings {
            let index = ((page.va >> 12) & 0x1ff) as usize;
            self.pt[index] = (coherent_address(page.pa) | PTE_VALID).to_le();
        }

        // PD0 has two 64-bit entries per index. The second points to the
        // small-page table and the first remains invalid.
        let pd0_index = ((first.va >> LEAF_BLOCK_SHIFT) & 0xff) as usize;
        let pd1_index = ((first.va >> 29) & 0x1ff) as usize;
        self.pd0[pd0_index][1] = coherent_address(tables_pa + 4 * PAGE_SIZE as u64).to_le();
        self.pd1[pd1_index] = coherent_address(tables_pa + 3 * PAGE_SIZE as u64).to_le();

        // VA bits 48:38 are zero throughout this address space.
        self.pd2[0] = coherent_address(tables_pa + 2 * PAGE_SIZE as u64).to_le();
        self.pdb[0] = coherent_address(tables_pa + PAGE_SIZE as u64).to_le();
        true
    }

    fn has_block_zero(&self, tables_pa: u64) -> bool {
        valid_table_address(tables_pa)
            && self.pdb[0] == coherent_address(tables_pa + PAGE_SIZE as u64).to_le()
            && self.pd2[0] == coherent_address(tables_pa + 2 * PAGE_SIZE as u64).to_le()
            && self.pd1[0] == coherent_address(tables_pa + 3 * PAGE_SIZE as u64).to_le()
            && self.pd0[0]
                == [
                    0,
                    coherent_address(tables_pa + 4 * PAGE_SIZE as u64).to_le(),
                ]
            && self.pt[0] == 0
    }
}

/// Contiguous, page-aligned coherent memory owned by the caller.
#[derive(Clone, Copy)]
pub struct DmaRange {
    /// GPU-visible DMA base address.
    pub pa: u64,
    pub pages: usize,
}

impl DmaRange {
    fn bounds(self, max_pages: usize) -> Option<Range<u64>> {
        if self.pages == 0 || self.pages > max_pages || !valid_page_address(self.pa) {
            return None;
        }
        let end = self.pa + self.pages as u64 * PAGE_SIZE as u64;
        (end <= ADDRESS_SPACE_END).then_some(self.pa..end)
    }
}

/// Five contiguous small-page tables for one pushbuffer and one framebuffer.
#[repr(C, align(4096))]
pub struct SurfaceTables {
    pt: [[u64; TABLE_ENTRIES]; SURFACE_TABLES_SIZE / PAGE_SIZE],
}

impl SurfaceTables {
    pub const ZERO: Self = Self {
        pt: [[0; TABLE_ENTRIES]; SURFACE_TABLES_SIZE / PAGE_SIZE],
    };

    /// Extend the block-zero root produced by Tables::program.
    ///
    /// The pushbuffer starts at PUSHBUFFER_VA and is read-only to the GPU.
    /// The writable pitch-linear framebuffer starts at FRAMEBUFFER_VA.
    /// Pass the actual DMA bases of both page-table objects. On rejection
    /// both objects are unchanged. Publish the tables and set the RAMIN
    /// limit to cover the framebuffer before exposing the address space.
    pub fn program(
        &mut self,
        root: &mut Tables,
        root_pa: u64,
        surface_pa: u64,
        pushbuffer: DmaRange,
        framebuffer: DmaRange,
    ) -> bool {
        let Some(pushbuffer_dma) = pushbuffer.bounds(MAX_PUSHBUFFER_PAGES) else {
            return false;
        };
        let Some(framebuffer_dma) = framebuffer.bounds(MAX_FRAMEBUFFER_PAGES) else {
            return false;
        };
        if !root.has_block_zero(root_pa) || !valid_table_address(surface_pa) {
            return false;
        }

        let first_slot = (PUSHBUFFER_VA >> LEAF_BLOCK_SHIFT) as usize;
        let next_slot = (FRAMEBUFFER_VA >> LEAF_BLOCK_SHIFT) as usize;
        let slots = first_slot..next_slot + framebuffer.pages.div_ceil(TABLE_ENTRIES);
        if root.pd0[slots.clone()].iter().any(|entry| *entry != [0; 2]) {
            return false;
        }

        let ranges = [
            root_pa..root_pa + TABLES_SIZE as u64,
            surface_pa..surface_pa + SURFACE_TABLES_SIZE as u64,
            pushbuffer_dma,
            framebuffer_dma,
        ];
        for (index, range) in ranges.iter().enumerate() {
            if ranges[..index]
                .iter()
                .any(|other| range.start < other.end && other.start < range.end)
            {
                return false;
            }
        }
        for &entry in &root.pt {
            let entry = u64::from_le(entry);
            let pa = entry_address(entry);
            if entry & PTE_VALID != 0 && ranges[1..].iter().any(|range| range.contains(&pa)) {
                return false;
            }
        }

        for page in &mut self.pt[..slots.len()] {
            page.fill(0);
        }
        for (index, leaf) in self.pt[0][..pushbuffer.pages].iter_mut().enumerate() {
            let pa = pushbuffer.pa + index as u64 * PAGE_SIZE as u64;
            *leaf = (coherent_address(pa) | PTE_VALID | PTE_READ_ONLY).to_le();
        }
        for index in 0..framebuffer.pages {
            let pa = framebuffer.pa + index as u64 * PAGE_SIZE as u64;
            self.pt[1 + index / TABLE_ENTRIES][index % TABLE_ENTRIES] =
                (coherent_address(pa) | PTE_VALID).to_le();
        }
        for (index, entry) in root.pd0[slots].iter_mut().enumerate() {
            entry[1] = coherent_address(surface_pa + index as u64 * PAGE_SIZE as u64).to_le();
        }
        true
    }
}

#[cfg(any(test, feature = "xavier-kms"))]
/// Additional small-page tables for the scatter source of a display copy.
#[repr(C, align(4096))]
pub struct SourceTables {
    pt: [[u64; TABLE_ENTRIES]; SOURCE_TABLES_SIZE / PAGE_SIZE],
}

#[cfg(any(test, feature = "xavier-kms"))]
impl SourceTables {
    pub const ZERO: Self = Self {
        pt: [[0; TABLE_ENTRIES]; SOURCE_TABLES_SIZE / PAGE_SIZE],
    };

    /// Attach read-only DMA pages in slice order starting at SOURCE_VA.
    ///
    /// The root must already contain the block-zero and surface mappings.
    /// The caller owns distinct source pages and keeps them disjoint from
    /// other mapped buffers and the scanout. Both table objects are inactive
    /// during programming. On rejection they stay intact. The caller
    /// publishes the tables and sets the RAMIN limit to cover the source.
    pub fn program(
        &mut self,
        root: &mut Tables,
        root_pa: u64,
        source_pt_pa: u64,
        pages: &[u64],
    ) -> bool {
        let first = (SOURCE_VA >> LEAF_BLOCK_SHIFT) as usize;
        let reserved = &root.pd0[first..first + SOURCE_TABLES_SIZE / PAGE_SIZE];
        if pages.is_empty()
            || pages.len() > MAX_FRAMEBUFFER_PAGES
            || !root.has_block_zero(root_pa)
            || source_pt_pa == 0
            || source_pt_pa & PAGE_MASK != 0
            || source_pt_pa > DMA_ADDRESS_END - SOURCE_TABLES_SIZE as u64
            || reserved.iter().any(|entry| *entry != [0; 2])
        {
            return false;
        }

        // SurfaceTables links the pushbuffer PT first, then a nonempty
        // contiguous prefix of framebuffer PTs without holes.
        let surface_first = (PUSHBUFFER_VA >> LEAF_BLOCK_SHIFT) as usize;
        let surface = &root.pd0[surface_first..first];
        let surface_pa = entry_address(u64::from_le(surface[0][1]));
        let attached = surface.iter().take_while(|entry| **entry != [0; 2]).count();
        if !valid_table_address(surface_pa)
            || attached < 2
            || surface[..attached]
                .iter()
                .enumerate()
                .any(|(index, entry)| {
                    *entry
                        != [
                            0,
                            coherent_address(surface_pa + index as u64 * PAGE_SIZE as u64).to_le(),
                        ]
                })
            || surface[attached..].iter().any(|entry| *entry != [0; 2])
        {
            return false;
        }

        let new_tables = source_pt_pa..source_pt_pa + SOURCE_TABLES_SIZE as u64;
        let old_tables = [
            root_pa..root_pa + TABLES_SIZE as u64,
            surface_pa..surface_pa + SURFACE_TABLES_SIZE as u64,
        ];
        if old_tables
            .iter()
            .any(|range| range.start < new_tables.end && new_tables.start < range.end)
            || root
                .pt
                .iter()
                .copied()
                .map(u64::from_le)
                .any(|entry| entry & PTE_VALID != 0 && new_tables.contains(&entry_address(entry)))
            || pages.iter().any(|&pa| {
                !(SOURCE_DMA_START..DMA_ADDRESS_END).contains(&pa)
                    || pa & PAGE_MASK != 0
                    || new_tables.contains(&pa)
                    || old_tables.iter().any(|range| range.contains(&pa))
            })
        {
            return false;
        }

        for (index, chunk) in pages.chunks(TABLE_ENTRIES).enumerate() {
            let pt = &mut self.pt[index];
            for (leaf, &pa) in pt.iter_mut().zip(chunk) {
                *leaf = (coherent_address(pa) | PTE_VALID | PTE_READ_ONLY).to_le();
            }
            pt[chunk.len()..].fill(0);
            root.pd0[first + index][1] =
                coherent_address(source_pt_pa + index as u64 * PAGE_SIZE as u64).to_le();
        }
        true
    }
}

fn entry_address(entry: u64) -> u64 {
    (entry << 4) & !PAGE_MASK
}

fn valid_page_address(address: u64) -> bool {
    address < ADDRESS_SPACE_END && address & PAGE_MASK == 0
}

fn valid_table_address(address: u64) -> bool {
    address <= ADDRESS_SPACE_END - TABLES_SIZE as u64 && address & PAGE_MASK == 0
}

fn coherent_address(address: u64) -> u64 {
    (address >> 4) | (COHERENT_SYSTEM << 1) | VOLATILE
}

/// Configure the root and VEID 0 in an existing RAMIN page.
///
/// `inclusive_limit` must be the last byte of a low 32-bit GPU VA page.
/// Use a limit that includes all mapped virtual pages. Other RAMIN fields
/// remain available to the FIFO or BAR2 initialization code.
pub fn program_ramin(ramin: &mut [u32; 1024], tables_pa: u64, inclusive_limit: u64) -> bool {
    if !valid_table_address(tables_pa)
        || inclusive_limit >= ADDRESS_SPACE_END
        || inclusive_limit & PAGE_MASK != PAGE_MASK
    {
        return false;
    }

    write_ramin(ramin, tables_pa, inclusive_limit);
    true
}

/// The render page-table pool supplies one aligned PDB page in the Xavier
/// 38-bit DMA aperture. R32 gk20a/mm_gk20a.c writes both halves of the
/// inclusive VA limit; hw_ram_gv11b.h likewise defines PDB high words
/// for the channel and for each subcontext.
#[cfg(any(test, keruba_gv11b_gr))]
pub(super) fn program_gr_ramin(
    ramin: &mut [u32; 1024],
    root_dma: u64,
    inclusive_limit: u64,
) -> bool {
    if root_dma == 0
        || root_dma >= 1 << 38
        || root_dma & PAGE_MASK != 0
        || inclusive_limit >= 1 << 40
        || inclusive_limit & PAGE_MASK != PAGE_MASK
    {
        return false;
    }
    write_ramin(ramin, root_dma, inclusive_limit);
    true
}

fn write_ramin(ramin: &mut [u32; 1024], tables_pa: u64, inclusive_limit: u64) {
    const PDB: usize = 0x200 / 4;
    const LIMIT: usize = 0x208 / 4;
    const VEID: usize = 0x21c / 4;
    const VALID_MASK: usize = 0x298 / 4;
    const SUBCONTEXTS: usize = 0x2a0 / 4;
    const SUBCONTEXT_COUNT: usize = 64;
    const SUBCONTEXT_WORDS: usize = 4;

    // Aligned physical address with coherent aperture, PDB volatility,
    // version 2 tables, and the format's 64 KiB large-page selector.
    let pdb = (tables_pa | COHERENT_SYSTEM | (1 << 2) | (1 << 10) | (1 << 11)) as u32;
    ramin[PDB] = pdb.to_le();
    let pdb_hi = ((tables_pa >> 32) as u32).to_le();
    ramin[PDB + 1] = pdb_hi;
    ramin[LIMIT] = (inclusive_limit as u32).to_le();
    ramin[LIMIT + 1] = ((inclusive_limit >> 32) as u32).to_le();
    ramin[VEID] = 0;

    let subcontexts = &mut ramin[SUBCONTEXTS..SUBCONTEXTS + SUBCONTEXT_COUNT * SUBCONTEXT_WORDS];
    for slot in subcontexts.chunks_exact_mut(SUBCONTEXT_WORDS) {
        slot.copy_from_slice(&[1u32.to_le(), 1u32.to_le(), 0, 0]);
    }
    subcontexts[0] = pdb.to_le();
    subcontexts[1] = pdb_hi;
    ramin[VALID_MASK] = 1u32.to_le();
    ramin[VALID_MASK + 1] = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_five_hardware_pages_and_coherent_entries() {
        use core::mem::{align_of, offset_of, size_of};

        assert_eq!(align_of::<Tables>(), 4096);
        assert_eq!(size_of::<Tables>(), 5 * 4096);
        assert_eq!(offset_of!(Tables, pdb), 0);
        assert_eq!(offset_of!(Tables, pd2), 4096);
        assert_eq!(offset_of!(Tables, pd1), 2 * 4096);
        assert_eq!(offset_of!(Tables, pd0), 3 * 4096);
        assert_eq!(offset_of!(Tables, pt), 4 * 4096);

        let mut tables = Tables::ZERO;
        let leaf = Mapping {
            va: 0x0010_0000,
            pa: 0x2000_2000,
        };
        assert!(tables.program(0x1000_0000, &[leaf]));
        assert_eq!(u64::from_le(tables.pdb[0]), 0x0100_010c);
        assert_eq!(u64::from_le(tables.pd2[0]), 0x0100_020c);
        assert_eq!(u64::from_le(tables.pd1[0]), 0x0100_030c);
        assert_eq!(tables.pd0[0].map(u64::from_le), [0, 0x0100_040c]);
        assert_eq!(u64::from_le(tables.pt[256]), 0x0200_020d);
        assert_eq!(tables.pt[255], 0);
        assert_eq!(tables.pt[257], 0);
    }

    #[test]
    fn supports_six_pages_at_the_upper_limit_and_clears_stale_entries() {
        let mut tables = Tables::ZERO;
        let mappings: [Mapping; 6] = core::array::from_fn(|index| Mapping {
            va: 0xffff_a000 + index as u64 * 4096,
            pa: 0x0200_0000 + index as u64 * 4096,
        });
        assert!(tables.program(0xffff_b000, &mappings));
        assert_eq!(tables.pd1[0], 0);
        assert_eq!(u64::from_le(tables.pd1[7]), 0x0fff_fe0c);
        assert_eq!(tables.pd0[255].map(u64::from_le), [0, 0x0fff_ff0c]);
        assert_eq!(tables.pt[505], 0);
        assert_eq!(u64::from_le(tables.pt[506]), 0x0020_000d);
        assert_eq!(u64::from_le(tables.pt[511]), 0x0020_050d);

        let bar = Mapping {
            va: 0x1000,
            pa: 0x0400_0000,
        };
        assert!(tables.program(0x1000_0000, &[bar]));
        assert_eq!(tables.pd1[7], 0);
        assert_eq!(tables.pd0[255], [0, 0]);
        assert_eq!(tables.pt[511], 0);
        assert_eq!(u64::from_le(tables.pt[1]), 0x0040_000d);
    }

    #[test]
    fn rejects_bad_mappings_before_writing() {
        let mut tables = Tables::ZERO;
        let root = 0x1000_0000;
        let first = Mapping {
            va: 0x001f_f000,
            pa: 0x0200_0000,
        };
        assert!(tables.program(root, &[first]));
        assert!(!tables.program(root, &[]));
        let excess: [_; MAX_MAPPINGS + 1] = core::array::from_fn(|i| Mapping {
            va: first.va + (i * PAGE_SIZE) as u64,
            pa: first.pa + (i * PAGE_SIZE) as u64,
        });
        assert!(!tables.program(root, &excess));
        for base in [root + 1, 0xffff_c000, u64::MAX] {
            assert!(!tables.program(base, &[first]));
        }
        for (va, pa) in [
            (0x0020_0000, 0x0200_1000),
            (first.va, 0x0200_1000),
            (0x001f_e000, first.pa),
            (0x001f_e000, root + 0x4000),
            (0x001f_e001, 0x0200_1000),
            (0x001f_e000, 0x0200_1001),
            (0x001f_e000, ADDRESS_SPACE_END),
            (ADDRESS_SPACE_END, 0x0200_1000),
            (u64::MAX, u64::MAX),
        ] {
            assert!(!tables.program(root, &[first, Mapping { va, pa }]));
        }
        assert_eq!(u64::from_le(tables.pt[511]), 0x0020_000d);
        assert_eq!(tables.pt[510], 0);
    }

    const ROOT_PA: u64 = 0x1000_0000;
    const SURFACE_PA: u64 = 0x1100_0000;
    const PRIMARY: Mapping = Mapping {
        va: 0x0010_0000,
        pa: 0x2000_2000,
    };
    const PUSH: DmaRange = DmaRange {
        pa: 0x2200_0000,
        pages: 32,
    };
    const FRAME: DmaRange = DmaRange {
        pa: 0x3000_0000,
        pages: 2025,
    };

    #[test]
    fn maps_maximum_surface_and_read_only_pushbuffer_in_five_hardware_pages() {
        use core::mem::{align_of, size_of, size_of_val};

        let mut root = Tables::ZERO;
        let mut surface = SurfaceTables::ZERO;
        assert_eq!(align_of::<SurfaceTables>(), PAGE_SIZE);
        assert_eq!(size_of::<SurfaceTables>(), 5 * PAGE_SIZE);
        assert_eq!(size_of_val(&surface.pt[0]), PAGE_SIZE);
        assert!(root.program(ROOT_PA, &[PRIMARY]));
        assert!(surface.program(&mut root, ROOT_PA, SURFACE_PA, PUSH, FRAME));

        assert_eq!(PUSHBUFFER_VA, 0x0020_0000);
        assert_eq!(FRAMEBUFFER_VA, 0x0040_0000);
        assert_eq!(u64::from_le(root.pdb[0]), 0x0100_010c);
        assert_eq!(u64::from_le(root.pd2[0]), 0x0100_020c);
        assert_eq!(u64::from_le(root.pd1[0]), 0x0100_030c);
        assert_eq!(root.pt[0], 0);
        assert_eq!(u64::from_le(root.pt[256]), 0x0200_020d);
        assert_eq!(root.pd0[0].map(u64::from_le), [0, 0x0100_040c]);
        for (entry, child) in root.pd0[1..=5].iter().zip(0..5u64) {
            assert_eq!(entry.map(u64::from_le), [0, 0x0110_000c + (child << 8)]);
        }
        assert_eq!(root.pd0[6], [0, 0]);

        for (index, leaf) in surface.pt[0][..32].iter().enumerate() {
            assert_eq!(u64::from_le(*leaf), 0x0220_004d + ((index as u64) << 8));
        }
        assert!(surface.pt[0][32..].iter().all(|&entry| entry == 0));
        let framebuffer = surface.pt[1..].iter().flatten().copied();
        for (index, leaf) in framebuffer.enumerate() {
            let expected = if index < 2025 {
                0x0300_000d + ((index as u64) << 8)
            } else {
                0
            };
            assert_eq!(u64::from_le(leaf), expected);
        }
    }

    #[test]
    fn maps_small_adjacent_ranges_at_the_dma_limit_without_attaching_unused_tables() {
        let mut root = Tables::ZERO;
        let mut surface = SurfaceTables::ZERO;
        assert!(root.program(ROOT_PA, &[PRIMARY]));
        // Unused root entries outside the requested slots stay untouched.
        let sentinel = 0xfeed_u64.to_le();
        root.pd0[3][1] = sentinel;
        surface.pt[1][1] = sentinel;
        surface.pt[3][3] = sentinel;
        assert!(surface.program(
            &mut root,
            ROOT_PA,
            SURFACE_PA,
            DmaRange {
                pa: 0xffff_e000,
                pages: 1
            },
            DmaRange {
                pa: 0xffff_f000,
                pages: 1
            },
        ));

        assert_eq!(u64::from_le(surface.pt[0][0]), 0x0fff_fe4d);
        assert_eq!(u64::from_le(surface.pt[1][0]), 0x0fff_ff0d);
        assert_eq!(surface.pt[1][1], 0);
        assert_eq!(surface.pt[3][3], sentinel);
        assert_eq!(root.pd0[3][1], sentinel);
        assert_eq!(root.pd0[4], [0, 0]);
        let linked = [root.pd0[1], root.pd0[2]];
        assert!(!surface.program(&mut root, ROOT_PA, SURFACE_PA, PUSH, FRAME));
        assert_eq!(root.pd0[1..3], linked);
        assert_eq!(u64::from_le(surface.pt[0][0]), 0x0fff_fe4d);
    }

    #[test]
    fn rejects_aliases_and_bad_bounds_before_changing_either_object() {
        let mut root = Tables::ZERO;
        let mut surface = SurfaceTables::ZERO;
        assert!(root.program(ROOT_PA, &[PRIMARY]));
        surface.pt[4][511] = 0x1234;
        let one = |pa| DmaRange { pa, pages: 1 };
        for (root_pa, surface_pa, push, frame) in [
            (ROOT_PA + 0x1000, SURFACE_PA, PUSH, FRAME),
            (ROOT_PA, SURFACE_PA + 1, PUSH, FRAME),
            (ROOT_PA, 0xffff_c000, PUSH, FRAME),
            (ROOT_PA, ROOT_PA + 0x4000, PUSH, FRAME),
            (ROOT_PA, PRIMARY.pa - 0x4000, PUSH, FRAME),
            (ROOT_PA, SURFACE_PA, one(ROOT_PA + 0x4000), FRAME),
            (ROOT_PA, SURFACE_PA, one(SURFACE_PA + 0x4000), FRAME),
            (ROOT_PA, SURFACE_PA, one(PRIMARY.pa), FRAME),
            (ROOT_PA, SURFACE_PA, PUSH, one(ROOT_PA + 0x4000)),
            (ROOT_PA, SURFACE_PA, PUSH, one(SURFACE_PA + 0x4000)),
            (ROOT_PA, SURFACE_PA, PUSH, one(PRIMARY.pa)),
            (ROOT_PA, SURFACE_PA, PUSH, one(PUSH.pa + 0x1f000)),
            (ROOT_PA, SURFACE_PA, one(FRAME.pa + 0x7e8000), FRAME),
            (ROOT_PA, SURFACE_PA, one(PUSH.pa + 1), FRAME),
            (ROOT_PA, SURFACE_PA, PUSH, one(FRAME.pa + 1)),
            (ROOT_PA, SURFACE_PA, one(u64::MAX), FRAME),
            (ROOT_PA, SURFACE_PA, PUSH, one(ADDRESS_SPACE_END)),
            (
                ROOT_PA,
                SURFACE_PA,
                DmaRange {
                    pa: 0xffff_f000,
                    pages: 2,
                },
                FRAME,
            ),
            (
                ROOT_PA,
                SURFACE_PA,
                PUSH,
                DmaRange {
                    pa: 0xffff_f000,
                    pages: 2,
                },
            ),
            (ROOT_PA, SURFACE_PA, DmaRange { pages: 0, ..PUSH }, FRAME),
            (ROOT_PA, SURFACE_PA, DmaRange { pages: 33, ..PUSH }, FRAME),
            (ROOT_PA, SURFACE_PA, PUSH, DmaRange { pages: 0, ..FRAME }),
            (
                ROOT_PA,
                SURFACE_PA,
                PUSH,
                DmaRange {
                    pages: 2026,
                    ..FRAME
                },
            ),
        ] {
            assert!(!surface.program(&mut root, root_pa, surface_pa, push, frame));
            assert!(root.pd0[1..=5].iter().all(|entry| *entry == [0, 0]));
            assert_eq!(u64::from_le(root.pt[256]), 0x0200_020d);
            assert_eq!(surface.pt[4][511], 0x1234);
        }
    }

    #[test]
    fn requires_a_programmed_block_zero_root_with_no_null_mapping() {
        let mut root = Tables::ZERO;
        let mut surface = SurfaceTables::ZERO;
        assert!(!surface.program(&mut root, ROOT_PA, SURFACE_PA, PUSH, FRAME));
        assert!(root.program(
            ROOT_PA,
            &[Mapping {
                va: 0x0020_1000,
                ..PRIMARY
            }]
        ));
        assert!(!surface.program(&mut root, ROOT_PA, SURFACE_PA, PUSH, FRAME));
        assert!(root.program(ROOT_PA, &[Mapping { va: 0, ..PRIMARY }]));
        assert!(!surface.program(&mut root, ROOT_PA, SURFACE_PA, PUSH, FRAME));
    }

    const SOURCE_ROOT_PA: u64 = 0x8200_0000;
    const SOURCE_SURFACE_PA: u64 = 0x8201_0000;
    const SOURCE_PT_PA: u64 = 0x0008_1000_0000;
    const SOURCE_PRIMARY: Mapping = Mapping {
        va: PRIMARY.va,
        pa: 0x8400_0000,
    };

    fn prepare_source_root(root: &mut Tables, surface: &mut SurfaceTables, frame: DmaRange) {
        assert!(root.program(SOURCE_ROOT_PA, &[SOURCE_PRIMARY]));
        assert!(surface.program(root, SOURCE_ROOT_PA, SOURCE_SURFACE_PA, PUSH, frame));
    }

    #[test]
    fn source_maps_scattered_low_and_high_pages_in_order() {
        use core::mem::{align_of, size_of};

        let mut root = Tables::ZERO;
        let mut surface = SurfaceTables::ZERO;
        let mut source = SourceTables::ZERO;
        assert_eq!(align_of::<SourceTables>(), PAGE_SIZE);
        assert_eq!(size_of::<SourceTables>(), 4 * PAGE_SIZE);
        prepare_source_root(&mut root, &mut surface, FRAME);
        let surface_slots = core::array::from_fn::<_, 6, _>(|i| root.pd0[i]);
        assert_eq!(SOURCE_VA, 0x00c0_0000);
        let mut pages: [u64; MAX_FRAMEBUFFER_PAGES] = core::array::from_fn(|i| {
            let base = if i % 2 == 0 {
                0x8000_0000
            } else {
                0x0001_2345_4000
            };
            base + i as u64 * 8192
        });
        pages[MAX_FRAMEBUFFER_PAGES - 1] = 0x000f_ffff_f000;
        assert!(source.program(&mut root, SOURCE_ROOT_PA, SOURCE_PT_PA, &pages));
        assert_eq!(root.pd0[..6], surface_slots);
        assert_eq!(root.pd0[10], [0; 2]);
        for index in 0..4 {
            assert_eq!(
                root.pd0[6 + index].map(u64::from_le),
                [0, 0x8100_000c + ((index as u64) << 8)]
            );
        }
        assert_eq!(u64::from_le(source.pt[0][0]), 0x0800_004d);
        assert_eq!(u64::from_le(source.pt[0][1]), 0x1234_564d);
        assert_eq!(u64::from_le(source.pt[3][488]), 0xffff_ff4d);
        for (index, &pa) in pages.iter().enumerate() {
            let leaf = u64::from_le(source.pt[index / 512][index % 512]);
            assert_eq!(entry_address(leaf), pa);
            assert_eq!(leaf & 0xff, 0x4d);
        }
        assert!(source.pt[3][489..].iter().all(|&pte| pte == 0));
    }

    #[test]
    fn source_attaches_only_needed_pages_and_leaves_no_mapped_tail() {
        let mut root = Tables::ZERO;
        let mut surface = SurfaceTables::ZERO;
        let mut source = SourceTables::ZERO;
        prepare_source_root(&mut root, &mut surface, DmaRange { pages: 1, ..FRAME });
        source.pt[0][1] = 0xcafe;
        source.pt[2][7] = 0xfeed;
        let high_pt = DMA_ADDRESS_END - SOURCE_TABLES_SIZE as u64;

        assert!(source.program(&mut root, SOURCE_ROOT_PA, high_pt, &[SOURCE_DMA_START]));
        assert_eq!(root.pd0[6].map(u64::from_le), [0, 0xffff_fc0c]);
        assert_eq!(root.pd0[7..10], [[0; 2]; 3]);
        assert_eq!(u64::from_le(source.pt[0][0]), 0x0800_004d);
        assert_eq!(source.pt[0][1], 0);
        assert_eq!(source.pt[2][7], 0xfeed);
        assert!(!source.program(&mut root, SOURCE_ROOT_PA, high_pt, &[0x8000_1000]));
        assert_eq!(u64::from_le(source.pt[0][0]), 0x0800_004d);
    }

    #[test]
    fn rejects_bad_source_pages_and_table_aliases_before_writing() {
        let mut root = Tables::ZERO;
        let mut surface = SurfaceTables::ZERO;
        let mut source = SourceTables::ZERO;
        // Check the entire SurfaceTables allocation, including the unused PTs.
        prepare_source_root(&mut root, &mut surface, DmaRange { pages: 1, ..FRAME });
        source.pt[3][511] = 0xfeed;
        for pa in [
            0,
            SOURCE_DMA_START - PAGE_SIZE as u64,
            SOURCE_DMA_START + 1,
            DMA_ADDRESS_END,
            u64::MAX,
            SOURCE_ROOT_PA,
            SOURCE_ROOT_PA + 0x4000,
            SOURCE_SURFACE_PA,
            SOURCE_SURFACE_PA + 0x4000,
            SOURCE_PT_PA,
            SOURCE_PT_PA + 0x3000,
        ] {
            let pages = [SOURCE_DMA_START, pa];
            assert!(!source.program(&mut root, SOURCE_ROOT_PA, SOURCE_PT_PA, &pages));
        }
        for bad_pt in [
            0,
            SOURCE_PT_PA + 1,
            DMA_ADDRESS_END - 0x3000,
            SOURCE_ROOT_PA - 0x1000,
            SOURCE_SURFACE_PA + 0x4000,
            SOURCE_PRIMARY.pa,
        ] {
            assert!(!source.program(&mut root, SOURCE_ROOT_PA, bad_pt, &[SOURCE_DMA_START]));
        }
        assert!(!source.program(&mut root, SOURCE_ROOT_PA, SOURCE_PT_PA, &[]));
        let too_many = [SOURCE_DMA_START; MAX_FRAMEBUFFER_PAGES + 1];
        assert!(!source.program(&mut root, SOURCE_ROOT_PA, SOURCE_PT_PA, &too_many));
        assert_eq!(root.pd0[6..10], [[0; 2]; 4]);
        assert_eq!(source.pt[3][511], 0xfeed);
    }

    #[test]
    fn rejects_missing_surface_links_and_preexisting_source_slots() {
        let mut root = Tables::ZERO;
        let mut surface = SurfaceTables::ZERO;
        let mut source = SourceTables::ZERO;
        let pages = [SOURCE_DMA_START];
        assert!(root.program(SOURCE_ROOT_PA, &[SOURCE_PRIMARY]));
        assert!(!source.program(&mut root, SOURCE_ROOT_PA, SOURCE_PT_PA, &pages));

        prepare_source_root(&mut root, &mut surface, FRAME);
        root.pd0[3] = [0; 2];
        assert!(!source.program(&mut root, SOURCE_ROOT_PA, SOURCE_PT_PA, &pages));

        prepare_source_root(&mut root, &mut surface, FRAME);
        root.pd0[9] = [1, 0];
        assert!(!source.program(&mut root, SOURCE_ROOT_PA, SOURCE_PT_PA, &pages));
        assert_eq!(root.pd0[6..9], [[0; 2]; 3]);
        assert_eq!(root.pd0[9], [1, 0]);
        assert_eq!(source.pt[0][0], 0);
    }

    #[test]
    fn render_root_uses_one_38_bit_page_and_full_40_bit_limit() {
        let mut ramin = [0xdead_beef; 1024];
        let last_root = (1u64 << 38) - PAGE_SIZE as u64;
        let last_va = (1u64 << 40) - 1;
        for (root, limit) in [
            (0, last_va),
            (last_root + 4, last_va),
            (1 << 38, last_va),
            (last_root, last_va - 1),
            (last_root, last_va + PAGE_SIZE as u64),
        ] {
            assert!(!program_gr_ramin(&mut ramin, root, limit));
        }
        assert!(ramin.iter().all(|&v| v == 0xdead_beef));
        assert!(program_gr_ramin(&mut ramin, last_root, last_va));
        assert_eq!(u32::from_le(ramin[0x204 / 4]), 0x3f);
        assert_eq!(ramin[0x2a4 / 4], ramin[0x204 / 4]);
        assert_eq!(u32::from_le(ramin[0x208 / 4]), u32::MAX);
        assert_eq!(u32::from_le(ramin[0x20c / 4]), 0xff);
        assert_eq!(ramin[0x210 / 4], 0xdead_beef);
    }

    #[test]
    fn programs_only_veid_zero_and_checks_the_inclusive_limit() {
        const SENTINEL: u32 = 0xaabb_ccdd;
        let mut ramin = [SENTINEL; 1024];
        let root = 0xffff_b000;
        assert!(!program_ramin(&mut ramin, root + 4096, 0xffff_ffff));
        assert!(!program_ramin(&mut ramin, root, 0x0020_0000));
        assert!(!program_ramin(&mut ramin, root, ADDRESS_SPACE_END | 0xfff));
        assert!(ramin.iter().all(|word| *word == SENTINEL));
        assert!(program_ramin(&mut ramin, root, 0x001f_ffff));

        assert_eq!(
            ramin[0x200 / 4..0x210 / 4],
            [0xffff_bc06u32.to_le(), 0, 0x001f_ffffu32.to_le(), 0,]
        );
        assert_eq!(ramin[0x21c / 4], 0);
        assert_eq!(ramin[0x298 / 4..0x2a0 / 4], [1u32.to_le(), 0]);
        assert_eq!(
            ramin[0x2a0 / 4..0x2b0 / 4],
            [0xffff_bc06u32.to_le(), 0, 0, 0]
        );
        for unused in ramin[0x2b0 / 4..0x6a0 / 4].chunks_exact(4) {
            assert_eq!(unused, [1u32.to_le(), 1u32.to_le(), 0, 0]);
        }
        for offset in [0x0ac, 0x1fc, 0x210, 0x218, 0x220, 0x294, 0x6a0] {
            assert_eq!(ramin[offset / 4], SENTINEL);
        }
    }
}
