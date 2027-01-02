//! GV11B global graphics context buffers for the first Xavier GR channel.
//! The caller owns GPU mappings, memory initialization, cache synchronization,
//! and GR idle/context-switch sequencing. All register offsets are GPU BAR0.
//!
//! R32.6.1 nvgpu HAL and global commit order:
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/hal_gv11b.c#L283-L294
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L946-L1018
//! Bundle, page pool, CB manager, and attribute base writes:
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gp10b/gr_gp10b.c#L394-L521
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gp10b/gr_gp10b.c#L1529-L1561
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gm20b/gr_gm20b.c#L116-L130
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L2110-L2137
//! Patch allocation and GR/FECS fields:
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv100/gr_gv100.c#L288-L339
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_gr_gv11b.h
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_ctxsw_prog_gv11b.h#L101-L116
//! Privileged register bitmap and restricted FECS mode:
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L2163-L2202
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L1980-L2000
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L4831-L4856

const PAGE: usize = 4096;
const GPU_VA_END: u64 = 1 << 40;
const TPCS: usize = 4;
const PPCS: usize = 2;
const VEIDS: usize = 64;
const BUNDLE_UNITS: u32 = 0x30;
const BUNDLE_UNIT_BYTES: u32 = 256;
const PAGE_POOL_UNITS: u32 = 0x200;
const PAGE_POOL_UNIT_BYTES: u32 = 256;
const BETA_CHUNKS_PER_TPC: u32 = 0x800;
const ALPHA_CHUNKS_PER_TPC: u32 = 0x800;
const CB_CHUNK_BYTES: u32 = 32;
const TEX_ATTR_UNIT_BYTES: u32 = 128;
const PPC_STRIDE: u32 = 0x200;
const PATCH_PAIR_BYTES: usize = 8;
const PATCH_PAIRS_PER_PAGE: usize = PAGE / PATCH_PAIR_BYTES;
const PATCH_PARTITION_PAIRS: usize = (1 + TPCS.div_ceil(32) + TPCS.div_ceil(4)) * VEIDS + 2;
// Even with one active VEID, the HAL sizes for all hardware VEIDs.
pub const PATCH_BYTES: usize = ((PATCH_PAIRS_PER_PAGE + PATCH_PARTITION_PAIRS)
    .next_multiple_of(PATCH_PAIRS_PER_PAGE)
    + 2 * PATCH_PAIRS_PER_PAGE)
    * PATCH_PAIR_BYTES;
pub const BUNDLE_BYTES: usize = (BUNDLE_UNITS * BUNDLE_UNIT_BYTES) as usize;
pub const PAGE_POOL_BYTES: usize = (PAGE_POOL_UNITS * PAGE_POOL_UNIT_BYTES) as usize;
pub const ATTRIBUTES_BYTES: usize =
    ((BETA_CHUNKS_PER_TPC + ALPHA_CHUNKS_PER_TPC) * CB_CHUNK_BYTES * TPCS as u32)
        .next_multiple_of(TEX_ATTR_UNIT_BYTES) as usize;
pub const PRIV_ACCESS_MAP_BYTES: usize = 512 * 1024;

const GLOBAL_WRITES: usize = 18;
const PPC_WRITES: usize = 6;
pub const PATCH_COUNT: usize = GLOBAL_WRITES + PPCS * PPC_WRITES;
const MAIN_PATCH_COUNT: usize = 0x10;
const MAIN_PATCH_LO: usize = 0x14;
const MAIN_PATCH_HI: usize = 0x18;
const MAIN_ACCESS_MAP_MODE: usize = 0xa0;
const MAIN_ACCESS_MAP_LO: usize = 0xa4;
const MAIN_ACCESS_MAP_HI: usize = 0xa8;
const USE_PRIV_ACCESS_MAP: u32 = 2;

const VALID: u32 = 1 << 31;
const BASE_VALID: u32 = 1 << 28;

const _: () = {
    // Attribute and alpha defaults fit the GV11B fields without clamping
    // for four active TPCs. The hardware allocation is aligned to 128 B.
    assert!(BETA_CHUNKS_PER_TPC * TPCS as u32 <= 0x3f_ffff);
    assert!(ALPHA_CHUNKS_PER_TPC * TPCS as u32 <= 0xffff);
    assert!(ATTRIBUTES_BYTES / TEX_ATTR_UNIT_BYTES as usize <= 0x1f_ffff);
    assert!(PATCH_COUNT <= PATCH_BYTES / PATCH_PAIR_BYTES);
    assert!(BUNDLE_BYTES.is_multiple_of(PAGE));
    assert!(PAGE_POOL_BYTES.is_multiple_of(PAGE));
    assert!(ATTRIBUTES_BYTES.is_multiple_of(PAGE));
};

/// Start addresses of complete mappings in this TSG's GPU virtual address space.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Addresses {
    pub bundle: u64,
    pub page_pool: u64,
    pub attributes: u64,
    pub patch: u64,
    pub priv_access_map: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Topology,
    Address,
    Overlap,
    PatchBuffer,
    AccessMapBuffer,
    ContextHeader,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Register {
    pub offset: u32,
    pub value: u32,
}

const fn write(offset: u32, value: u32) -> Register {
    Register { offset, value }
}

/// A direct device or golden-setup read/modify/write, in R32 write order.
/// Capture the five current words before applying any of these masks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimesliceRegister {
    pub offset: u32,
    pub enable_bits: u32,
}

impl TimesliceRegister {
    pub const fn enable(self, current: u32) -> Register {
        write(self.offset, current | self.enable_bits)
    }
}

// gr_gv11b_commit_global_timeslice. These are direct register writes,
// separate from the FECS global buffer patch pairs.
pub const TIMESLICE_REGISTERS: [TimesliceRegister; 5] = [
    TimesliceRegister {
        offset: 0x41980c,
        enable_bits: 0x10,
    },
    TimesliceRegister {
        offset: 0x41be08,
        enable_bits: 0x04,
    },
    TimesliceRegister {
        offset: 0x4064c0,
        enable_bits: 1 << 31,
    },
    TimesliceRegister {
        offset: 0x405800,
        enable_bits: 1 << 27,
    },
    TimesliceRegister {
        offset: 0x419c00,
        enable_bits: 0x08,
    },
];

/// GV11B shader warp exception reporting, including OOR_ADDR_REPORT (bit 14).
/// See R32 hw_gr_gv11b.h, gr_gpcs_tpcs_sms_hww_warp_esr_report_mask_r.
pub const SM_WARP_ESR_REPORT_MASK: u32 = 0x419ea8;

/// Initialize the R32 restrictive GV11B register bitmap. A bit corresponds
/// to one aligned GPU BAR0 dword offset. Store the bitmap in an owned,
/// non-user-writable allocation and synchronize it before binding the TSG.
pub fn write_priv_access_map(output: &mut [u8]) -> Result<(), Error> {
    let output = output
        .get_mut(..PRIV_ACCESS_MAP_BYTES)
        .ok_or(Error::AccessMapBuffer)?;
    output.fill(0);
    let single = [
        0x404468, 0x418300, 0x418800, 0x418e00, 0x419864, 0x419a04, 0x419a08, 0x419ba4, 0x419e84,
    ];
    let bundle_control = (0x418e40..=0x418e50).step_by(4);
    let bundle_address = (0x418e58..=0x418e94).step_by(4);
    for offset in single
        .into_iter()
        .chain(bundle_control)
        .chain(bundle_address)
    {
        let bit = offset / 4;
        output[bit / 8] |= 1 << (bit % 8);
    }
    Ok(())
}

/// Mesa NVK programs the SM warp report mask during graphics queue
/// initialization (mesa-25.0.7, nvk_cmd_draw.c). Its two Volta MME
/// calls set fragment helper behavior and tune warp exception reporting.
/// R32 already lists the first dword. The render context also needs the
/// second. The bitmap is dword-granular, so the full mask is mutable.
pub fn write_render_access_map(output: &mut [u8]) -> Result<(), Error> {
    write_priv_access_map(output)?;
    let bit = SM_WARP_ESR_REPORT_MASK as usize / 4;
    output[bit / 8] |= 1 << (bit % 8);
    Ok(())
}

#[derive(Debug)]
pub struct Program {
    registers: [Register; PATCH_COUNT],
    patch_va: u64,
    access_map_va: u64,
}

impl Program {
    /// `pes_masks` is indexed by the two physical PPCs of GPC 0. It must
    /// partition all four TPC IDs and both PPCs must be present. `va_end`
    /// is the end-exclusive limit of the caller's GPU VM. The 40-bit GR
    /// aperture also limits every supplied mapping. CPU or DMA addresses
    /// are unrelated to these values and remain the mapping caller's job.
    pub fn new(addresses: Addresses, pes_masks: [u8; PPCS], va_end: u64) -> Result<Self, Error> {
        let [pes0, pes1] = pes_masks;
        if pes0 == 0 || pes1 == 0 || pes0 & pes1 != 0 || pes0 | pes1 != (1 << TPCS) - 1 {
            return Err(Error::Topology);
        }
        let mut ranges = [(0, 0); 5];
        for (index, (start, bytes)) in [
            (addresses.bundle, BUNDLE_BYTES),
            (addresses.page_pool, PAGE_POOL_BYTES),
            (addresses.attributes, ATTRIBUTES_BYTES),
            (addresses.patch, PATCH_BYTES),
            (addresses.priv_access_map, PRIV_ACCESS_MAP_BYTES),
        ]
        .into_iter()
        .enumerate()
        {
            let end = start.checked_add(bytes as u64).ok_or(Error::Address)?;
            if start == 0 || !start.is_multiple_of(PAGE as u64) || end > va_end.min(GPU_VA_END) {
                return Err(Error::Address);
            }
            if ranges[..index]
                .iter()
                .any(|&(lo, hi)| start < hi && lo < end)
            {
                return Err(Error::Overlap);
            }
            ranges[index] = (start, end);
        }

        let page_pool = (addresses.page_pool >> 8) as u32;
        let bundle = (addresses.bundle >> 8) as u32;
        let attributes = (addresses.attributes >> 12) as u32;
        // AB_DIST_CFG2 stores limits in tokens and 32-byte bundle units.
        let bundle_state_limit = (BUNDLE_BYTES as u32 / 32).min(0x302);
        let max_output = ALPHA_CHUNKS_PER_TPC * CB_CHUNK_BYTES / 128;
        let mut registers = [write(0, 0); PATCH_COUNT];
        registers[..GLOBAL_WRITES].copy_from_slice(&[
            write(0x40800c, page_pool),
            write(0x408010, VALID), // HWMAX total-page encoding is zero.
            write(0x419004, page_pool),
            write(0x419008, 0),
            write(0x408004, bundle),
            write(0x408008, VALID | BUNDLE_UNITS),
            write(0x418e24, bundle),
            write(0x418e28, VALID | BUNDLE_UNITS),
            write(0x4064c8, bundle_state_limit << 16 | 0x380),
            write(0x418810, VALID | attributes),
            write(0x419848, BASE_VALID | attributes),
            write(0x419c2c, BASE_VALID | attributes),
            write(0x419c2c, BASE_VALID | attributes), // GV11B repeats the inherited write.
            write(0x419e00, attributes),
            write(
                0x419e04,
                VALID | (ATTRIBUTES_BYTES as u32 / TEX_ATTR_UNIT_BYTES),
            ),
            write(0x405830, BETA_CHUNKS_PER_TPC),
            write(0x40585c, ALPHA_CHUNKS_PER_TPC),
            write(0x4064c4, max_output << 16 | 0xffff),
        ]);

        // GP10B's CB manager packs alpha first and beta second. Offsets
        // are in 32-byte chunks from the same attribute allocation base.
        let mut alpha_offset = 0;
        let mut beta_offset = ALPHA_CHUNKS_PER_TPC * TPCS as u32;
        for (ppc, (mask, writes)) in pes_masks
            .into_iter()
            .zip(registers[GLOBAL_WRITES..].chunks_exact_mut(PPC_WRITES))
            .enumerate()
        {
            let ppc = ppc as u32;
            let alpha = ALPHA_CHUNKS_PER_TPC * mask.count_ones();
            let beta = BETA_CHUNKS_PER_TPC * mask.count_ones();
            let stride = ppc * PPC_STRIDE;
            writes.copy_from_slice(&[
                write(0x5030c0 + stride, beta),
                write(0x5030f4 + stride, beta_offset),
                write(0x5030f0 + stride, beta),
                write(0x5030e4 + stride, alpha),
                write(0x5030f8 + stride, alpha_offset),
                write(0x418ea0 + ppc * 4, beta),
            ]);
            alpha_offset += alpha;
            beta_offset += beta;
        }
        debug_assert_eq!(beta_offset * CB_CHUNK_BYTES, ATTRIBUTES_BYTES as u32);
        Ok(Self {
            registers,
            patch_va: addresses.patch,
            access_map_va: addresses.priv_access_map,
        })
    }

    /// Direct global writes during golden generation, in FECS patch order.
    pub const fn registers(&self) -> &[Register; PATCH_COUNT] {
        &self.registers
    }

    /// Point the copied main context image at its initialized access map
    /// using the restrictive mode. The per-VEID header carries its own
    /// copy of the same raw address.
    pub fn write_access_map_header(&self, main_header: &mut [u8]) -> Result<(), Error> {
        if main_header.len() < MAIN_ACCESS_MAP_HI + 4 {
            return Err(Error::ContextHeader);
        }
        put_word(main_header, MAIN_ACCESS_MAP_LO, self.access_map_va as u32);
        put_word(
            main_header,
            MAIN_ACCESS_MAP_HI,
            (self.access_map_va >> 32) as u32,
        );
        put_word(main_header, MAIN_ACCESS_MAP_MODE, USE_PRIV_ACCESS_MAP);
        Ok(())
    }

    /// Initialize the fresh patch buffer and the three patch fields of the
    /// already copied main context image. `patch` starts at the mapped patch
    /// base. Keep both mappings inactive until the caller synchronizes them.
    /// Short storage leaves both slices untouched.
    pub fn write_patch(&self, patch: &mut [u8], main_header: &mut [u8]) -> Result<(), Error> {
        let patch = patch.get_mut(..PATCH_BYTES).ok_or(Error::PatchBuffer)?;
        if main_header.len() < MAIN_PATCH_HI + 4 {
            return Err(Error::ContextHeader);
        }
        patch.fill(0);
        for (pair, register) in patch
            .chunks_exact_mut(PATCH_PAIR_BYTES)
            .zip(&self.registers)
        {
            put_word(pair, 0, register.offset);
            put_word(pair, 4, register.value);
        }
        put_word(main_header, MAIN_PATCH_LO, self.patch_va as u32);
        put_word(main_header, MAIN_PATCH_HI, (self.patch_va >> 32) as u32);
        put_word(main_header, MAIN_PATCH_COUNT, PATCH_COUNT as u32);
        Ok(())
    }
}

fn put_word(bytes: &mut [u8], offset: usize, word: u32) {
    bytes[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADDRESSES: Addresses = Addresses {
        bundle: 0x0010_0000,
        page_pool: 0x0010_3000,
        attributes: 0x0012_3000,
        patch: 0x001a_3000,
        priv_access_map: 0x001a_7000,
    };

    #[test]
    fn sizes_and_full_patch_order_match_the_r32_hal() {
        assert_eq!(
            [
                BUNDLE_BYTES,
                PAGE_POOL_BYTES,
                ATTRIBUTES_BYTES,
                PATCH_BYTES,
                PRIV_ACCESS_MAP_BYTES
            ],
            [0x3000, 0x20000, 0x80000, 0x4000, 0x80000],
        );
        let program = Program::new(ADDRESSES, [0b0011, 0b1100], 1 << 32).unwrap();
        assert_eq!(
            *program.registers(),
            [
                write(0x40800c, 0x1030),
                write(0x408010, 0x8000_0000),
                write(0x419004, 0x1030),
                write(0x419008, 0),
                write(0x408004, 0x1000),
                write(0x408008, 0x8000_0030),
                write(0x418e24, 0x1000),
                write(0x418e28, 0x8000_0030),
                write(0x4064c8, 0x0180_0380),
                write(0x418810, 0x8000_0123),
                write(0x419848, 0x1000_0123),
                write(0x419c2c, 0x1000_0123),
                write(0x419c2c, 0x1000_0123),
                write(0x419e00, 0x123),
                write(0x419e04, 0x8000_1000),
                write(0x405830, 0x800),
                write(0x40585c, 0x800),
                write(0x4064c4, 0x0200_ffff),
                write(0x5030c0, 0x1000),
                write(0x5030f4, 0x2000),
                write(0x5030f0, 0x1000),
                write(0x5030e4, 0x1000),
                write(0x5030f8, 0),
                write(0x418ea0, 0x1000),
                write(0x5032c0, 0x1000),
                write(0x5032f4, 0x3000),
                write(0x5032f0, 0x1000),
                write(0x5032e4, 0x1000),
                write(0x5032f8, 0x1000),
                write(0x418ea4, 0x1000),
            ],
        );
    }

    #[test]
    fn asymmetric_pes_masks_pack_each_ppcs_actual_tpc_count() {
        let program = Program::new(ADDRESSES, [0b0100, 0b1011], 1 << 32).unwrap();
        let registers = program.registers();
        assert_eq!(registers[18], write(0x5030c0, 0x800));
        assert_eq!(registers[19], write(0x5030f4, 0x2000));
        assert_eq!(registers[24], write(0x5032c0, 0x1800));
        assert_eq!(registers[25], write(0x5032f4, 0x2800));
        assert_eq!(registers[28], write(0x5032f8, 0x800));
        for masks in [[0, 15], [15, 0], [3, 8], [3, 13], [3, 28]] {
            assert_eq!(
                Program::new(ADDRESSES, masks, 1 << 32).unwrap_err(),
                Error::Topology
            );
        }
    }

    #[test]
    fn mappings_are_page_aligned_disjoint_and_inside_both_limits() {
        let masks = [3, 12];
        let exact_end = ADDRESSES.priv_access_map + PRIV_ACCESS_MAP_BYTES as u64;
        assert!(Program::new(ADDRESSES, masks, exact_end).is_ok());
        assert_eq!(
            Program::new(ADDRESSES, masks, exact_end - 1).unwrap_err(),
            Error::Address
        );
        for bundle in [0, 0x100, 0x0010_0100, GPU_VA_END - 0x2000, u64::MAX - 0xfff] {
            let bad = Addresses {
                bundle,
                ..ADDRESSES
            };
            assert_eq!(
                Program::new(bad, masks, u64::MAX).unwrap_err(),
                Error::Address
            );
        }
        let alias = Addresses {
            patch: ADDRESSES.attributes + ATTRIBUTES_BYTES as u64 - PAGE as u64,
            ..ADDRESSES
        };
        assert_eq!(
            Program::new(alias, masks, 1 << 32).unwrap_err(),
            Error::Overlap
        );
        let alias = Addresses {
            priv_access_map: ADDRESSES.page_pool,
            ..ADDRESSES
        };
        assert_eq!(
            Program::new(alias, masks, 1 << 32).unwrap_err(),
            Error::Overlap
        );

        let addresses = Addresses {
            bundle: GPU_VA_END - BUNDLE_BYTES as u64,
            ..ADDRESSES
        };
        let program = Program::new(addresses, masks, GPU_VA_END).unwrap();
        assert_eq!(program.registers()[4].value, 0xffff_ffd0);
    }

    #[test]
    fn patch_serializes_little_endian_and_updates_only_main_patch_fields() {
        let addresses = Addresses {
            patch: 0x12_3456_7000,
            ..ADDRESSES
        };
        let program = Program::new(addresses, [3, 12], GPU_VA_END).unwrap();
        let mut patch = [0x9b; PATCH_BYTES + 4];
        let mut header = [0xa5; 0x100];
        program.write_patch(&mut patch, &mut header).unwrap();
        assert_eq!(&patch[..8], &[0x0c, 0x80, 0x40, 0, 0x30, 0x10, 0, 0]);
        assert_eq!(
            &patch[(PATCH_COUNT - 1) * 8..PATCH_COUNT * 8],
            &[0xa4, 0x8e, 0x41, 0, 0, 0x10, 0, 0]
        );
        assert!(patch[PATCH_COUNT * 8..PATCH_BYTES].iter().all(|&b| b == 0));
        assert_eq!(&patch[PATCH_BYTES..], &[0x9b; 4]);
        assert_eq!(&header[..0x10], &[0xa5; 0x10]);
        assert_eq!(
            &header[0x10..0x1c],
            &[30, 0, 0, 0, 0, 0x70, 0x56, 0x34, 0x12, 0, 0, 0]
        );
        assert_eq!(&header[0x1c..], &[0xa5; 0xe4]);
    }

    #[test]
    fn short_patch_storage_or_context_header_leaves_both_slices_intact() {
        let program = Program::new(ADDRESSES, [3, 12], 1 << 32).unwrap();
        let mut patch = [0xa5; PATCH_BYTES];
        let mut header = [0x5a; 0x1c];
        assert_eq!(
            program.write_patch(&mut patch[..PATCH_BYTES - 1], &mut header),
            Err(Error::PatchBuffer)
        );
        assert_eq!(
            program.write_patch(&mut patch, &mut header[..0x1b]),
            Err(Error::ContextHeader)
        );
        assert_eq!(patch, [0xa5; PATCH_BYTES]);
        assert_eq!(header, [0x5a; 0x1c]);
    }

    #[test]
    fn access_bitmap_contains_exactly_the_r32_production_allowlist() {
        let permitted = [
            0x404468, 0x418300, 0x418800, 0x418e00, 0x418e40, 0x418e44, 0x418e48, 0x418e4c,
            0x418e50, 0x418e58, 0x418e5c, 0x418e60, 0x418e64, 0x418e68, 0x418e6c, 0x418e70,
            0x418e74, 0x418e78, 0x418e7c, 0x418e80, 0x418e84, 0x418e88, 0x418e8c, 0x418e90,
            0x418e94, 0x419864, 0x419a04, 0x419a08, 0x419ba4, 0x419e84,
        ];
        let mut bitmap = vec![0xa5; PRIV_ACCESS_MAP_BYTES + 1];
        assert_eq!(
            write_priv_access_map(&mut bitmap[..PRIV_ACCESS_MAP_BYTES - 1]),
            Err(Error::AccessMapBuffer)
        );
        assert!(bitmap.iter().all(|&byte| byte == 0xa5));
        write_priv_access_map(&mut bitmap).unwrap();

        let mut present = Vec::new();
        for (index, byte) in bitmap[..PRIV_ACCESS_MAP_BYTES].iter().enumerate() {
            for bit in 0..8 {
                if byte & (1 << bit) != 0 {
                    present.push((index * 8 + bit) * 4);
                }
            }
        }
        assert_eq!(present, permitted);
        assert_eq!(bitmap[PRIV_ACCESS_MAP_BYTES], 0xa5);
    }

    #[test]
    fn render_profile_adds_only_the_sm_warp_exception_mask() {
        let mut boot = vec![0xa5; PRIV_ACCESS_MAP_BYTES + 1];
        let mut render = boot.clone();
        assert_eq!(
            write_render_access_map(&mut render[..PRIV_ACCESS_MAP_BYTES - 1]),
            Err(Error::AccessMapBuffer)
        );
        assert_eq!(render, boot);
        write_priv_access_map(&mut boot).unwrap();
        write_render_access_map(&mut render).unwrap();
        let bit = 0x419ea8 / 4;
        assert_eq!(boot[bit / 8] & (1 << (bit % 8)), 0);
        boot[bit / 8] |= 1 << (bit % 8);
        assert_eq!(render, boot);
    }

    #[test]
    fn access_map_header_writes_use_map_and_address_without_touching_other_fields() {
        let addresses = Addresses {
            priv_access_map: 0xab_1234_5000,
            ..ADDRESSES
        };
        let program = Program::new(addresses, [3, 12], GPU_VA_END).unwrap();
        let mut header = [0x5a; 0x100];
        assert_eq!(
            program.write_access_map_header(&mut header[..0xab]),
            Err(Error::ContextHeader)
        );
        assert_eq!(header, [0x5a; 0x100]);
        program.write_access_map_header(&mut header).unwrap();
        assert_eq!(&header[..0xa0], &[0x5a; 0xa0]);
        assert_eq!(
            &header[0xa0..0xac],
            &[2, 0, 0, 0, 0, 0x50, 0x34, 0x12, 0xab, 0, 0, 0]
        );
        assert_eq!(&header[0xac..], &[0x5a; 0x54]);
    }

    #[test]
    fn timeslice_enables_its_bits_in_the_current_words() {
        assert_eq!(
            TIMESLICE_REGISTERS.map(|register| register.enable(0x101)),
            [
                write(0x41980c, 0x111),
                write(0x41be08, 0x105),
                write(0x4064c0, 0x8000_0101),
                write(0x405800, 0x0800_0101),
                write(0x419c00, 0x109),
            ],
        );
    }
}
