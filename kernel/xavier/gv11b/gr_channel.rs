//! One ordinary GV11B GR channel and TSG on the Xavier graphics runlist.
//! Encodes coherent memory records only. The caller owns FIFO and FECS MMIO,
//! context-switch ordering, backing storage, and cache synchronization.
//!
//! R32.6.1 nvgpu RAMFC, runlist, and GR-side BAR2 method buffer:
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/fifo_gv11b.c
//! GP10B USERD and the Volta GPFIFO signature selected by the GV11B HAL:
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gp10b/fifo_gp10b.c#L45-L71
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/hal_gv11b.c#L215-L217
//! VEID header, WFI pointer and context image transfer:
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/subctx_gv11b.c#L55-L146
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L2918-L2952
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L1661-L1712
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L1937-L2054

use super::{channel, gr_buffers};

const PAGE: usize = 4096;
const GPU_ADDRESS_END: u64 = 1 << 40;
const BAR2_ADDRESS_END: u64 = 32 * 1024 * 1024;
const CHANNEL_COUNT: u16 = 512;
const RAMFC_WORDS: usize = 0x200 / 4;
const COHERENT: u32 = 2;
const VALID_INSTANCE: u32 = 1 << 31;
const VOLTA_CHANNEL_GPFIFO_A: u32 = 0xc36f;
const GR_AND_CE_VALID_SW_ENGINE: u32 = (3 << 16) | 0x1f;
pub(super) const DEFAULT_SLICE_US: u32 = 128 << 3;
const DEFAULT_TSG_TIMESLICE: u32 = (128 << 24) | (3 << 16) | 1;

/// R32.6.1 common/fifo/channel.c:gk20a_channel_get_timescale_from_timeslice,
/// include/nvgpu/ptimer.h and gv11b/fifo_gv11b.c:gv11b_get_tsg_runlist_entry.
/// Xavier PTIMER source and reference are both 31.25 MHz. Divide by
/// powers of two until the requested duration fits the 8-bit timeout.
/// The low bit marks this as the TSG record. The RAMFC value is separate.
pub(super) fn timeslice(us: u32) -> Option<u32> {
    if !(1000..=50_000).contains(&us) {
        return None;
    }
    let shift = us.ilog2() - 7;
    Some(((us >> shift) << 24) | (shift << 16) | 1)
}
const DEFAULT_RAMFC_TIMESLICE: u32 = 0x1000_3080;
const VIRTUAL_WFI: u32 = 1 << 2;
const GPFIFO_ORDER: u32 = channel::GPFIFO_ENTRIES.ilog2();
const _: () = assert!(channel::GPFIFO_BYTES <= PAGE);

pub const FECS_HEADER_BYTES: usize = 0x100;
pub const XAVIER_WATCHDOG_MS: u32 = 5_000;
const HEADER_CONTROL: usize = 0x0c;
const HEADER_VEID_TYPE: u32 = 0x21;
const PATCH_LO: usize = 0x14;
const PATCH_HI: usize = 0x18;
const ZCULL_MODE: usize = 0x1c;
const ZCULL_LO: usize = 0x20;
const PM_MODE: usize = 0x28;
const PM_LO: usize = 0x2c;
const MISC: usize = 0x3c;
const ZCULL_HI: usize = 0x60;
const PMU_OPTIONS: usize = 0x70;
const CONTEXT_HI: usize = 0x78;
const CONTEXT_LO: usize = 0x7c;
const PM_HI: usize = 0x94;
const ACCESS_LO: usize = 0xa4;
const ACCESS_HI: usize = 0xa8;
const SAVE_COUNTS: [usize; 6] = [0xd0, 0xd4, 0xd8, 0xdc, 0xf4, 0xf8];

/// Fixed geometry for a first channel compatible with the existing 128-entry ring.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Channel {
    pub chid: u16,
    pub tsgid: u16,
    pub ramin_dma: u64,
    pub userd_dma: u64,
    pub gpfifo_va: u64,
    pub method_bar2_va: u64,
    /// Value of the physical copy-engine presence mask, with no floorswept bits.
    pub pce_mask: u32,
    /// Enabled channel watchdog limit in milliseconds, or 0 if disabled.
    pub acquire_timeout_ms: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Context {
    pub veid_header_va: u64,
    pub main_va: u64,
    pub golden_va: u64,
    /// Byte length of each image reported by FECS, before page rounding.
    pub image_bytes: usize,
    pub globals: gr_buffers::Addresses,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Id,
    DmaAddress,
    Bar2Address,
    VirtualAddress,
    VirtualOverlap,
    Vm,
    ImageSize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Main,
    Golden,
}

#[derive(Debug)]
pub struct Prepared {
    records: [u32; channel::RUNLIST_WORDS],
    instance_word: u32,
    context: Context,
}

/// Size of the GR runqueue's engine-method buffer in the hidden BAR2 VM.
/// R32 uses the same size for each queue and selects queue zero for ordinary GR.
pub const fn method_buffer_bytes(pce_mask: u32) -> usize {
    (27 * 5 * (13 * pce_mask.count_ones() as usize + 2)).next_multiple_of(PAGE)
}

/// Encode the R32 semaphore acquire pause/retry limits from the channel watchdog.
fn acquire_value(timeout_ms: u32) -> u32 {
    const RETRY: u32 = 0x102;
    if timeout_ms == 0 {
        return RETRY;
    }
    let ticks = (u64::from(timeout_ms) * 80 / 100) * 1_000_000 / 1024;
    let width = u64::BITS - ticks.leading_zeros();
    let exponent = width.saturating_sub(16).min(15);
    let mantissa = (ticks >> exponent).min(0xffff) as u32;
    RETRY | (1 << 31) | (mantissa << 15) | (exponent << 11)
}

impl Channel {
    /// Configure unpublished coherent storage. First install the existing
    /// single-VEID GPU VM in RAMIN. `va_end` is the page-aligned exclusive
    /// limit matching RAMIN, and all image and framebuffer VM ownership is
    /// still the caller's responsibility. An error leaves all slices intact.
    pub fn configure(
        self,
        context: Context,
        va_end: u64,
        ramin: &mut [u32; channel::RAMIN_WORDS],
        userd: &mut [u32; channel::USERD_WORDS],
        header: &mut [u8; FECS_HEADER_BYTES],
    ) -> Result<Prepared, Error> {
        if self.chid >= CHANNEL_COUNT || self.tsgid >= CHANNEL_COUNT {
            return Err(Error::Id);
        }
        let userd_bytes = size_of_val(userd) as u64;
        if !fits(self.ramin_dma, PAGE as u64, PAGE as u64, GPU_ADDRESS_END)
            || !fits(self.userd_dma, userd_bytes, userd_bytes, GPU_ADDRESS_END)
            || self.userd_dma & !(PAGE as u64 - 1) == self.ramin_dma
        {
            return Err(Error::DmaAddress);
        }
        if !fits(
            self.method_bar2_va,
            method_buffer_bytes(self.pce_mask) as u64,
            PAGE as u64,
            BAR2_ADDRESS_END,
        ) {
            return Err(Error::Bar2Address);
        }
        if va_end == 0 || va_end > GPU_ADDRESS_END || !va_end.is_multiple_of(PAGE as u64) {
            return Err(Error::VirtualAddress);
        }
        let limit = u64::from(u32::from_le(ramin[0x208 / 4]))
            | (u64::from(u32::from_le(ramin[0x20c / 4])) << 32);
        if limit != va_end - 1 || ramin[0x298 / 4] != 1u32.to_le() || ramin[0x29c / 4] != 0 {
            return Err(Error::Vm);
        }
        if context.image_bytes < FECS_HEADER_BYTES || !context.image_bytes.is_multiple_of(4) {
            return Err(Error::ImageSize);
        }
        let image_mapping = context
            .image_bytes
            .checked_next_multiple_of(PAGE)
            .ok_or(Error::ImageSize)?;
        let mut ranges = [(0, 0); 9];
        let globals = context.globals;
        for (index, (start, bytes)) in [
            (self.gpfifo_va, PAGE),
            (context.veid_header_va, PAGE),
            (context.main_va, image_mapping),
            (context.golden_va, image_mapping),
            (globals.patch, gr_buffers::PATCH_BYTES),
            (globals.priv_access_map, gr_buffers::PRIV_ACCESS_MAP_BYTES),
            (globals.bundle, gr_buffers::BUNDLE_BYTES),
            (globals.page_pool, gr_buffers::PAGE_POOL_BYTES),
            (globals.attributes, gr_buffers::ATTRIBUTES_BYTES),
        ]
        .into_iter()
        .enumerate()
        {
            if !fits(start, bytes as u64, PAGE as u64, va_end) {
                return Err(Error::VirtualAddress);
            }
            let end = start + bytes as u64;
            if ranges[..index]
                .iter()
                .any(|&(lo, hi)| start < hi && lo < end)
            {
                return Err(Error::VirtualOverlap);
            }
            ranges[index] = (start, end);
        }

        // R32's initial setup clears RAMFC as a whole. VM/PDB fields begin
        // at 0x200 and retain their existing restricted VEID-0 policy.
        ramin[..RAMFC_WORDS].fill(0);
        for (offset, word) in [
            (0x008, self.userd_dma as u32 | COHERENT),
            (0x00c, high(self.userd_dma)),
            (0x010, VOLTA_CHANNEL_GPFIFO_A),
            (0x030, acquire_value(self.acquire_timeout_ms)),
            (0x048, self.gpfifo_va as u32),
            (0x04c, high(self.gpfifo_va) | (GPFIFO_ORDER << 16)),
            (0x084, 0x2040_0000),
            (0x094, 0x3000_0001),
            (0x0ac, GR_AND_CE_VALID_SW_ENGINE),
            (0x0e8, u32::from(self.chid)),
            (0x0f4, 1 << 12), // Ordinary USER with USERD writeback.
            (0x0f8, DEFAULT_RAMFC_TIMESLICE),
            (0x210, context.veid_header_va as u32 | VIRTUAL_WFI),
            (0x214, high(context.veid_header_va)),
            (0x218, 0), // RAMIN WFI VEID, matching the cleared RAMFC VEID.
            (0x220, self.method_bar2_va as u32),
            (0x224, high(self.method_bar2_va)),
        ] {
            ramin[offset / 4] = word.to_le();
        }
        userd.fill(0);
        header.fill(0);
        put_word(header, HEADER_CONTROL, HEADER_VEID_TYPE);
        put_address(header, ACCESS_LO, ACCESS_HI, globals.priv_access_map);
        put_address(header, PATCH_LO, PATCH_HI, globals.patch);
        // A fresh WFI-only channel has null Z-cull and PM pointers.
        put_address(header, CONTEXT_LO, CONTEXT_HI, context.main_va);

        Ok(Prepared {
            instance_word: VALID_INSTANCE | (COHERENT << 28) | (self.ramin_dma >> 12) as u32,
            records: [
                DEFAULT_TSG_TIMESLICE,
                1,
                u32::from(self.tsgid),
                0,
                self.userd_dma as u32 | (COHERENT << 6) | (COHERENT << 4),
                high(self.userd_dma),
                self.ramin_dma as u32 | u32::from(self.chid),
                high(self.ramin_dma),
            ]
            .map(u32::to_le),
            context,
        })
    }
}

impl Prepared {
    /// TSG and channel records as little-endian words for the GR runlist.
    pub const fn runlist(&self) -> &[u32; channel::RUNLIST_WORDS] {
        &self.records
    }

    /// Coherent physical RAMIN and valid bit. This is the CCSR INSTANCE word
    /// and FECS current-context data for both the bind and golden save phases.
    pub const fn instance_word(&self) -> u32 {
        self.instance_word
    }

    /// Change the raw context image pointer in the same VEID header. The
    /// RAMIN WFI pointer continues to address this header in virtual mode.
    /// Only call while the channel cannot be scheduled. Synchronize the
    /// header before the next FECS operation or runlist publication.
    pub fn set_target(&self, header: &mut [u8; FECS_HEADER_BYTES], target: Target) {
        let va = match target {
            Target::Main => self.context.main_va,
            Target::Golden => self.context.golden_va,
        };
        put_address(header, CONTEXT_LO, CONTEXT_HI, va);
    }

    /// Before FECS golden save, seed just its main header from the current
    /// normal image and disable Z-cull save/restore. Both allocations must
    /// cover the FECS-reported image size. The tail is for FECS to write.
    pub fn seed_golden(&self, main: &[u8], golden: &mut [u8]) -> Result<(), Error> {
        if self.context.image_bytes > main.len().min(golden.len()) {
            return Err(Error::ImageSize);
        }
        golden[..FECS_HEADER_BYTES].copy_from_slice(&main[..FECS_HEADER_BYTES]);
        put_word(golden, ZCULL_MODE, 1);
        put_address(golden, ZCULL_LO, ZCULL_HI, 0);
        Ok(())
    }

    /// After FECS confirms a golden save and the caller has synchronized
    /// both images for CPU access, copy the reported bytes and apply the
    /// stock WFI-only post-copy fields. Apply gr_buffers' main patch and
    /// access-map fields afterward, prior to starting the channel.
    pub fn load_golden(&self, golden: &[u8], main: &mut [u8]) -> Result<(), Error> {
        let bytes = self.context.image_bytes;
        if bytes > golden.len().min(main.len()) {
            return Err(Error::ImageSize);
        }
        main[..bytes].copy_from_slice(&golden[..bytes]);
        for offset in SAVE_COUNTS {
            put_word(main, offset, 0);
        }
        put_word(main, MISC, word(main, MISC) & !(1 << 3));
        put_word(main, PMU_OPTIONS, 0); // Default clock boosting disabled.
        put_word(main, PM_MODE, word(main, PM_MODE) & !7);
        put_address(main, PM_LO, PM_HI, 0);
        Ok(())
    }
}

fn fits(start: u64, bytes: u64, align: u64, end: u64) -> bool {
    start != 0 && start.is_multiple_of(align) && start.checked_add(bytes).is_some_and(|x| x <= end)
}

const fn high(address: u64) -> u32 {
    (address >> 32) as u32
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn put_word(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_address(bytes: &mut [u8], lo: usize, hi: usize, va: u64) {
    put_word(bytes, lo, va as u32);
    put_word(bytes, hi, high(va));
}

#[cfg(test)]
mod tests {
    use super::super::vm;
    use super::*;

    const CHANNEL: Channel = Channel {
        chid: 0x12,
        tsgid: 0x15,
        ramin_dma: 0x8200_0000,
        userd_dma: 0x8200_1600,
        gpfifo_va: 0x10_0000,
        method_bar2_va: 0x2_0000,
        pce_mask: 0b0101_0001,
        acquire_timeout_ms: XAVIER_WATCHDOG_MS,
    };
    const IMAGE_BYTES: usize = 0x1280;
    const CONTEXT: Context = Context {
        veid_header_va: 0x10_1000,
        main_va: 0x10_2000,
        golden_va: 0x10_4000,
        image_bytes: IMAGE_BYTES,
        globals: gr_buffers::Addresses {
            patch: 0x10_6000,
            priv_access_map: 0x10_a000,
            bundle: 0x18_a000,
            page_pool: 0x18_d000,
            attributes: 0x1a_d000,
        },
    };
    const VA_END: u64 = 0x40_0000;
    type Ramin = [u32; channel::RAMIN_WORDS];
    type Userd = [u32; channel::USERD_WORDS];
    type Header = [u8; FECS_HEADER_BYTES];

    fn memory() -> (Ramin, Userd, Header) {
        let mut ramin = [0x12; channel::RAMIN_WORDS];
        assert!(vm::program_ramin(&mut ramin, 0x8400_0000, VA_END - 1));
        (
            ramin,
            [u32::MAX; channel::USERD_WORDS],
            [0xa5; FECS_HEADER_BYTES],
        )
    }

    #[test]
    fn xavier_timeslice_matches_the_r32_timeout_and_shift() {
        assert_eq!(timeslice(999), None);
        assert_eq!(timeslice(1000), Some(0xfa02_0001));
        assert_eq!(timeslice(DEFAULT_SLICE_US), Some(DEFAULT_TSG_TIMESLICE));
        assert_eq!(timeslice(12345), Some(0xc006_0001));
        assert_eq!(timeslice(50000), Some(0xc308_0001));
        assert_eq!(timeslice(50001), None);
        for us in 1000..=50_000 {
            let word = timeslice(us).unwrap();
            let shift = (word >> 16) & 15;
            let rounded = (word >> 24) << shift;
            assert!(rounded <= us && us - rounded < 1 << shift);
            assert_eq!(word & 0x00f0_ffff, 1);
            assert!(word >> 24 >= 128);
        }
    }

    #[test]
    fn initializes_r32_ramfc_userd_header_and_runlist() {
        let (mut ramin, mut userd, mut header) = memory();
        let mut expected = ramin;
        let channel = CHANNEL
            .configure(CONTEXT, VA_END, &mut ramin, &mut userd, &mut header)
            .unwrap();
        expected[..0x200 / 4].fill(0);
        for (offset, word) in [
            (0x008, 0x8200_1602u32),
            (0x010, 0xc36f),
            (0x030, 0xf735_b102),
            (0x048, 0x10_0000),
            (0x04c, 0x70000),
            (0x084, 0x2040_0000),
            (0x094, 0x3000_0001),
            (0x0ac, 0x3001f),
            (0x0e8, 0x12),
            (0x0f4, 0x1000),
            (0x0f8, 0x1000_3080),
            (0x210, 0x10_1004),
            (0x214, 0),
            (0x218, 0),
            (0x220, 0x2_0000),
            (0x224, 0),
        ] {
            expected[offset / 4] = word.to_le();
        }
        assert_eq!(ramin, expected);
        assert_eq!(userd, [0; channel::USERD_WORDS]);
        assert_eq!(channel.instance_word(), 0xa008_2000);
        assert_eq!(
            channel.runlist().map(u32::from_le),
            [0x8003_0001, 1, 0x15, 0, 0x8200_16a0, 0, 0x8200_0012, 0]
        );
        let mut expected = [0; FECS_HEADER_BYTES];
        put_word(&mut expected, 0x0c, 0x21);
        put_word(&mut expected, 0x14, 0x10_6000);
        put_word(&mut expected, 0x7c, 0x10_2000);
        put_word(&mut expected, 0xa4, 0x10_a000);
        assert_eq!(header, expected);
    }

    #[test]
    fn preserves_address_high_words_and_switches_only_the_context_pointer() {
        let (mut ramin, mut userd, mut header) = memory();
        let va_hi = 0x12_0000_0000;
        let vm_end = va_hi + VA_END;
        ramin[0x20c / 4] = 0x12u32.to_le();
        let channel = Channel {
            ramin_dma: 0xab_8200_0000,
            userd_dma: 0x07_8200_1600,
            gpfifo_va: CHANNEL.gpfifo_va + va_hi,
            ..CHANNEL
        };
        let context = Context {
            veid_header_va: CONTEXT.veid_header_va + va_hi,
            golden_va: 0x03_3210_4000,
            main_va: CONTEXT.main_va + va_hi,
            globals: gr_buffers::Addresses {
                patch: CONTEXT.globals.patch + va_hi,
                ..CONTEXT.globals
            },
            ..CONTEXT
        };
        // The golden mapping is above 32 bits and below va_hi.
        let prepared = channel
            .configure(context, vm_end, &mut ramin, &mut userd, &mut header)
            .unwrap();
        assert_eq!(prepared.instance_word(), 0xaab8_2000);
        assert_eq!(prepared.runlist()[5], 7u32.to_le());
        assert_eq!(prepared.runlist()[7], 0xabu32.to_le());
        assert_eq!(ramin[0x00c / 4], 7u32.to_le());
        assert_eq!(ramin[0x04c / 4], 0x0007_0012u32.to_le());
        assert_eq!(ramin[0x214 / 4], 0x12u32.to_le());
        assert_eq!((word(&header, 0x18), word(&header, 0x78)), (0x12, 0x12));
        let mut expected = header;
        put_word(&mut expected, 0x78, 3);
        put_word(&mut expected, 0x7c, 0x3210_4000);
        prepared.set_target(&mut header, Target::Golden);
        assert_eq!(header, expected);
        prepared.set_target(&mut header, Target::Main);
        assert_eq!(
            (word(&header, 0x78), word(&header, 0x7c)),
            (0x12, 0x10_2000)
        );
    }

    #[test]
    fn seeds_only_the_golden_header_then_loads_exactly_the_fecs_image() {
        let (mut ramin, mut userd, mut header) = memory();
        let prepared = CHANNEL
            .configure(CONTEXT, VA_END, &mut ramin, &mut userd, &mut header)
            .unwrap();
        let mut main = [0xff; IMAGE_BYTES + 4];
        let mut golden = [0x67; IMAGE_BYTES + 4];
        prepared.seed_golden(&main, &mut golden).unwrap();
        assert_eq!(word(&golden, 0x1c), 1);
        assert_eq!((word(&golden, 0x20), word(&golden, 0x60)), (0, 0));
        assert_eq!(&golden[0x100..], &[0x67; IMAGE_BYTES + 4 - 0x100]);
        golden[0x100..IMAGE_BYTES].fill(0x9a);
        prepared.load_golden(&golden, &mut main).unwrap();
        for offset in [0xd0, 0xd4, 0xd8, 0xdc, 0xf4, 0xf8, 0x70, 0x2c, 0x94] {
            assert_eq!(word(&main, offset), 0);
        }
        assert_eq!(word(&main, 0x3c), 0xffff_fff7);
        assert_eq!(word(&main, 0x28), 0xffff_fff8);
        assert_eq!(word(&main, 0xfc), u32::MAX);
        assert_eq!(&main[0x100..IMAGE_BYTES], &[0x9a; IMAGE_BYTES - 0x100]);
        assert_eq!(&main[IMAGE_BYTES..], &[0xff; 4]);
    }

    #[test]
    fn validates_all_resources_before_writing_any_of_them() {
        let (mut ramin, mut userd, mut header) = memory();
        let original = (ramin, userd, header);
        for (channel, context, va_end, error) in [
            (
                Channel {
                    chid: 512,
                    ..CHANNEL
                },
                CONTEXT,
                VA_END,
                Error::Id,
            ),
            (
                Channel {
                    userd_dma: CHANNEL.ramin_dma + 0x200,
                    ..CHANNEL
                },
                CONTEXT,
                VA_END,
                Error::DmaAddress,
            ),
            (
                Channel {
                    ramin_dma: GPU_ADDRESS_END,
                    ..CHANNEL
                },
                CONTEXT,
                VA_END,
                Error::DmaAddress,
            ),
            (
                Channel {
                    method_bar2_va: BAR2_ADDRESS_END - PAGE as u64,
                    ..CHANNEL
                },
                CONTEXT,
                VA_END,
                Error::Bar2Address,
            ),
            (
                CHANNEL,
                Context {
                    veid_header_va: CONTEXT.golden_va,
                    ..CONTEXT
                },
                VA_END,
                Error::VirtualOverlap,
            ),
            (
                CHANNEL,
                Context {
                    main_va: VA_END - PAGE as u64,
                    ..CONTEXT
                },
                VA_END,
                Error::VirtualAddress,
            ),
            (CHANNEL, CONTEXT, VA_END - PAGE as u64, Error::Vm),
            (
                CHANNEL,
                Context {
                    image_bytes: usize::MAX - 3,
                    ..CONTEXT
                },
                VA_END,
                Error::ImageSize,
            ),
        ] {
            assert_eq!(
                channel
                    .configure(context, va_end, &mut ramin, &mut userd, &mut header)
                    .unwrap_err(),
                error
            );
            assert_eq!((ramin, userd, header), original);
        }

        let prepared = CHANNEL
            .configure(CONTEXT, VA_END, &mut ramin, &mut userd, &mut header)
            .unwrap();
        let mut golden = [0x5a; IMAGE_BYTES];
        let mut main = [0xa5; IMAGE_BYTES];
        assert_eq!(
            prepared.seed_golden(&main[..IMAGE_BYTES - 1], &mut golden),
            Err(Error::ImageSize)
        );
        assert_eq!(
            prepared.load_golden(&golden[..IMAGE_BYTES - 1], &mut main),
            Err(Error::ImageSize)
        );
        assert_eq!(golden, [0x5a; IMAGE_BYTES]);
        assert_eq!(main, [0xa5; IMAGE_BYTES]);
    }

    #[test]
    fn method_buffer_and_watchdog_defaults_follow_the_xavier_production_configuration() {
        assert_eq!(method_buffer_bytes(0b1000_0100), 0x1000);
        assert_eq!(method_buffer_bytes(0b1000_0101), 0x2000);
        assert_eq!(method_buffer_bytes(u32::MAX), 0xe000);
        assert_eq!(acquire_value(0), 0x102);
        assert_eq!(acquire_value(XAVIER_WATCHDOG_MS), 0xf735_b102);
        assert_eq!(acquire_value(u32::MAX), 0xffff_f902);
    }
}
