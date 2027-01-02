// Coherent 4 KiB GV11B mappings for a single copy-engine or BAR2 address space.
//
// Nouveau's Volta layout, memory apertures, and version-2 page-table fields:
// https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgv100.c
// https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgp100.c
// https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgf100.c
// R32 GV11B coherent PTE aperture and read-only bit:
// https://github.com/OE4T/linux-nvgpu/blob/cd26a9e24802bf0c6be4c9d7faa112906c1b8977/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_gmmu_gv11b.h#L279-L294

use core::ops::Range;

pub const PAGE_SIZE: usize = 4096;
pub const TABLES_SIZE: usize = 5 * PAGE_SIZE;
pub const MAX_MAPPINGS: usize = 6;
pub const SURFACE_TABLES_SIZE: usize = 5 * PAGE_SIZE;
pub const PUSHBUFFER_VA: u64 = 0x0020_0000;
pub const FRAMEBUFFER_VA: u64 = 0x0040_0000;

const ADDRESS_SPACE_END: u64 = 1 << 32;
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
        if !valid_table_address(root_pa)
            || !valid_table_address(surface_pa)
            || root.pdb[0] != coherent_address(root_pa + PAGE_SIZE as u64).to_le()
            || root.pd2[0] != coherent_address(root_pa + 2 * PAGE_SIZE as u64).to_le()
            || root.pd1[0] != coherent_address(root_pa + 3 * PAGE_SIZE as u64).to_le()
            || root.pd0[0] != [0, coherent_address(root_pa + 4 * PAGE_SIZE as u64).to_le()]
            || root.pt[0] != 0
        {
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
            let pa = (entry << 4) & !PAGE_MASK;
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
    ramin[PDB + 1] = 0;
    ramin[LIMIT] = (inclusive_limit as u32).to_le();
    ramin[LIMIT + 1] = 0;
    ramin[VEID] = 0;

    let subcontexts = &mut ramin[SUBCONTEXTS..SUBCONTEXTS + SUBCONTEXT_COUNT * SUBCONTEXT_WORDS];
    for slot in subcontexts.chunks_exact_mut(SUBCONTEXT_WORDS) {
        slot.copy_from_slice(&[1u32.to_le(), 1u32.to_le(), 0, 0]);
    }
    subcontexts[0] = pdb.to_le();
    subcontexts[1] = 0;
    ramin[VALID_MASK] = 1u32.to_le();
    ramin[VALID_MASK + 1] = 0;
    true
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
        assert!(!tables.program(root, &[first; 7]));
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
