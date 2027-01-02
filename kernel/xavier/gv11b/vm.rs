// Coherent 4 KiB GV11B mappings for a single copy-engine or BAR2 address space.
//
// Nouveau's Volta layout, memory apertures, and version-2 page-table fields:
// https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgv100.c
// https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgp100.c
// https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgf100.c

pub const PAGE_SIZE: usize = 4096;
pub const TABLES_SIZE: usize = 5 * PAGE_SIZE;
pub const MAX_MAPPINGS: usize = 6;

const ADDRESS_SPACE_END: u64 = 1 << 32;
const PAGE_MASK: u64 = PAGE_SIZE as u64 - 1;
const COHERENT_SYSTEM: u64 = 2;
const PTE_VALID: u64 = 1;
const VOLATILE: u64 = 1 << 3;
const TABLE_ENTRIES: usize = PAGE_SIZE / 8;
const LEAF_BLOCK_SHIFT: u32 = 21;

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
