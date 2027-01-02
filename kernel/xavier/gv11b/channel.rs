//! GV11B channel data for one user channel on an asynchronous CE runlist.
//!
//! GV100 RAMFC, CE context and runlist encodings in Nouveau:
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/engine/fifo/gv100.c#L35-L130
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/engine/fifo/gv100.c#L200-L226
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nouveau_chan.c#L299-L310
//! GV11B channel count, RAM formats and USERD fields in NVIDIA R32:
//! https://github.com/OE4T/linux-nvgpu/blob/cd26a9e24802bf0c6be4c9d7faa112906c1b8977/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_ccsr_gv11b.h#L59-L97
//! https://github.com/OE4T/linux-nvgpu/blob/cd26a9e24802bf0c6be4c9d7faa112906c1b8977/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_ram_gv11b.h#L471-L783

pub const RAMIN_WORDS: usize = 1024;
pub const USERD_WORDS: usize = 128;
pub const RUNLIST_WORDS: usize = 8;
pub const GPFIFO_ENTRIES: usize = super::cursor::ENTRIES as usize;
const _: () = assert!(GPFIFO_ENTRIES > 1 && GPFIFO_ENTRIES.is_power_of_two());
pub const GPFIFO_BYTES: usize = GPFIFO_ENTRIES * 8;

/// Indices in the little-endian USERD word array.
pub const USERD_GP_GET: usize = 0x88 / 4;
pub const USERD_GP_PUT: usize = 0x8c / 4;

const RAMIN_BYTES: u32 = (RAMIN_WORDS * 4) as u32;
const USERD_BYTES: u32 = (USERD_WORDS * 4) as u32;
const BAR2_BYTES: u32 = 32 * 1024 * 1024;
const ID_COUNT: u16 = 512;
const COHERENT: u32 = 2;
pub(super) const CE_CTX_VALID: u32 = 1 << 17;
const USERD_WRITEBACK: u32 = 1 << 12;
const TSG_TYPE: u32 = 1;
const TSG_TIMESLICE: u32 = (128 << 24) | (3 << 16);

/// Addresses are already translated into their GPU-visible address spaces.
/// `runqueue` is the selector inside the chosen runlist.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Channel {
    pub chid: u16,
    pub tsgid: u16,
    pub runqueue: u8,
    pub ramin_dma: u32,
    pub userd_dma: u32,
    pub gpfifo_va: u32,
    pub ce_method_va: u32,
    pub ce_method_bytes: u32,
}

impl Channel {
    /// Initialize a fresh channel and return one TSG record and one channel record.
    ///
    /// The caller supplies a zeroed, inactive RAMIN with its PDB, limit and
    /// VEID already set. The CE method buffer is a separate, zeroed mapping
    /// in the hidden BAR2 VM. The caller keeps the complete mappings and
    /// coherent backing storage live until the channel has stopped.
    ///
    /// All words are stored little-endian. On invalid input both arrays
    /// retain their original contents.
    pub fn configure(
        self,
        ramin: &mut [u32; RAMIN_WORDS],
        userd: &mut [u32; USERD_WORDS],
    ) -> Option<[u32; RUNLIST_WORDS]> {
        let ce_end = self.ce_method_va.checked_add(self.ce_method_bytes)?;
        if self.chid >= ID_COUNT
            || self.tsgid >= ID_COUNT
            || self.runqueue > 1
            || self.ramin_dma == 0
            || !self.ramin_dma.is_multiple_of(RAMIN_BYTES)
            || self.userd_dma == 0
            || !self.userd_dma.is_multiple_of(USERD_BYTES)
            || self.userd_dma & !(RAMIN_BYTES - 1) == self.ramin_dma
            || self.gpfifo_va == 0
            || !self.gpfifo_va.is_multiple_of(GPFIFO_BYTES as u32)
            || self.ce_method_va == 0
            || !self.ce_method_va.is_multiple_of(RAMIN_BYTES)
            || self.ce_method_bytes == 0
            || !self.ce_method_bytes.is_multiple_of(RAMIN_BYTES)
            || ce_end > BAR2_BYTES
        {
            return None;
        }

        // Match Nouveau's nonprivileged GV100 RAMFC defaults. The async
        // CE has a method buffer and no graphics context.
        for (offset, value) in [
            (0x008, self.userd_dma | COHERENT),
            (0x00c, 0),           // USERD address high.
            (0x010, 0xface),      // PBDMA signature.
            (0x030, 0x7fff_f902), // Acquire retry and timeout defaults.
            (0x048, self.gpfifo_va),
            (0x04c, GPFIFO_ENTRIES.ilog2() << 16),
            (0x084, 0x2040_0000), // USER, main level, first, incrementing.
            (0x094, 0x3000_0001), // Active DMA on subdevice zero.
            (0x0ac, CE_CTX_VALID),
            (0x0e4, 0), // Ordinary HCE privilege.
            (0x0e8, u32::from(self.chid)),
            (0x0f4, USERD_WRITEBACK),
            (0x0f8, 0x1000_3080), // Enabled runlist timeslice.
            (0x220, self.ce_method_va),
            (0x224, 0), // BAR2 method buffer address high.
        ] {
            ramin[offset / 4] = value.to_le();
        }
        userd.fill(0);

        Some(
            [
                TSG_TIMESLICE | TSG_TYPE,
                1, // One channel follows this TSG.
                u32::from(self.tsgid),
                0,
                self.userd_dma
                    | (COHERENT << 6)
                    | (COHERENT << 4)
                    | (u32::from(self.runqueue) << 1),
                0, // USERD address high.
                self.ramin_dma | u32::from(self.chid),
                0, // RAMIN address high.
            ]
            .map(u32::to_le),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANNEL: Channel = Channel {
        chid: 0x12,
        tsgid: 0x34,
        runqueue: 1,
        ramin_dma: 0x8200_0000,
        userd_dma: 0x8200_1600,
        gpfifo_va: 0x10_0000,
        ce_method_va: 0x4000,
        ce_method_bytes: 0x2000,
    };

    #[test]
    fn builds_the_exact_user_channel_and_preserves_vm_words() {
        let mut ramin = [0; RAMIN_WORDS];
        // RAMFC's VEID and the PDB, limits and subcontexts belong to the VM.
        let vm = [
            (0x0fc, 0x0102_0304u32),
            (0x200, 0x1122_3344),
            (0x204, 0x5566_7788),
            (0x208, 0x1234_abcd),
            (0x20c, 0x12),
            (0x21c, 0x34),
            (0x298, 1),
            (0x29c, 0x56),
            (0x2a0, 0xdead_beef),
            (0x2a4, 0xcafe_1234),
            (0x3a0, 0x4321_aaaa),
        ];
        for (offset, value) in vm {
            ramin[offset / 4] = value.to_le();
        }
        let mut userd = [u32::MAX; USERD_WORDS];
        let runlist = CHANNEL.configure(&mut ramin, &mut userd).unwrap();
        assert_eq!(
            runlist.map(u32::from_le),
            [0x8003_0001, 1, 0x34, 0, 0x8200_16a2, 0, 0x8200_0012, 0]
        );

        let mut expected = [0; RAMIN_WORDS];
        for (offset, value) in vm.into_iter().chain([
            (0x008, 0x8200_1602),
            (0x010, 0xface),
            (0x030, 0x7fff_f902),
            (0x048, 0x10_0000),
            (0x04c, 0x0007_0000),
            (0x084, 0x2040_0000),
            (0x094, 0x3000_0001),
            (0x0ac, 0x0002_0000),
            (0x0e8, 0x12),
            (0x0f4, 0x1000),
            (0x0f8, 0x1000_3080),
            (0x220, 0x4000),
        ]) {
            expected[offset / 4] = value.to_le();
        }
        assert_eq!(ramin, expected);
        assert!(userd.iter().all(|&value| value == 0));
        assert_eq!((USERD_GP_GET, USERD_GP_PUT), (34, 35));
    }

    #[test]
    fn validates_boundaries_before_touching_buffers() {
        let mut ramin = [u32::MAX; RAMIN_WORDS];
        let mut userd = [u32::MAX; USERD_WORDS];
        for channel in [
            Channel {
                chid: 512,
                ..CHANNEL
            },
            Channel {
                tsgid: 512,
                ..CHANNEL
            },
            Channel {
                runqueue: 2,
                ..CHANNEL
            },
            Channel {
                ramin_dma: 0,
                ..CHANNEL
            },
            Channel {
                ramin_dma: CHANNEL.ramin_dma + 512,
                ..CHANNEL
            },
            Channel {
                userd_dma: 0,
                ..CHANNEL
            },
            Channel {
                userd_dma: CHANNEL.userd_dma + 256,
                ..CHANNEL
            },
            Channel {
                userd_dma: CHANNEL.ramin_dma + 512,
                ..CHANNEL
            },
            Channel {
                gpfifo_va: 0,
                ..CHANNEL
            },
            Channel {
                gpfifo_va: CHANNEL.gpfifo_va + 8,
                ..CHANNEL
            },
            Channel {
                ce_method_va: 0,
                ..CHANNEL
            },
            Channel {
                ce_method_va: CHANNEL.ce_method_va + 8,
                ..CHANNEL
            },
            Channel {
                ce_method_bytes: 0,
                ..CHANNEL
            },
            Channel {
                ce_method_bytes: 0x1001,
                ..CHANNEL
            },
            Channel {
                ce_method_va: BAR2_BYTES - 4096,
                ..CHANNEL
            },
            Channel {
                ce_method_va: 0xffff_f000,
                ..CHANNEL
            },
        ] {
            assert_eq!(channel.configure(&mut ramin, &mut userd), None);
            assert!(ramin.iter().chain(&userd).all(|&value| value == u32::MAX));
        }

        ramin.fill(0);
        let runlist = Channel {
            chid: 511,
            tsgid: 511,
            runqueue: 0,
            ramin_dma: 0xffff_f000,
            userd_dma: 0xffff_ee00,
            gpfifo_va: 0xffff_fc00,
            ce_method_va: BAR2_BYTES - CHANNEL.ce_method_bytes,
            ..CHANNEL
        }
        .configure(&mut ramin, &mut userd)
        .unwrap();
        assert_eq!(
            runlist.map(u32::from_le),
            [0x8003_0001, 1, 511, 0, 0xffff_eea0, 0, 0xffff_f1ff, 0]
        );
    }
}
