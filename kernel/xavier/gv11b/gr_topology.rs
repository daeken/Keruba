// SPDX-License-Identifier: MIT
//! GV11B topology calculations for one GPC, one active FBP, two PES slots,
//! up to four enabled TPCs and two SMs per TPC. Inputs are logical hardware
//! topology after floorsweeping, with the stock driver mask policy.
//!
//! Based on the NVIDIA R32.6.1 nvgpu driver (NVIDIA Corporation, MIT):
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv100/gr_gv100.c#L44-L285
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L1267-L1358
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L3580-L3755
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L4406-L4510
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L2629-L2719
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L2825-L2916

pub const FS_GPC: u32 = 0x502608;
pub const PES_TPC_MASK: [u32; 2] = [0x500c30, 0x500c34];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    TpcCount,
    PesMasks,
    ZcullBanks,
    LtcCount,
}

/// SM assignment indexed by the global software SM ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sm {
    pub global_tpc: u8,
    pub logical_tpc: u8,
    pub pes: u8,
    /// TPC register index after packing TPCs by PES, then by logical TPC ID.
    pub register_tpc: u8,
    pub sm_in_tpc: u8,
}

#[derive(Debug)]
pub struct Topology {
    tpcs: u8,
    pes: [u8; 2],
    order: [u8; 4],
    zcull_banks: u8,
    ltcs: u8,
}

impl Topology {
    /// The caller supplies raw FS_GPC/PES register samples and the active LTC
    /// count. R32 enumerates TPC bits below the reported available TPC count
    /// and PES slots below the occupied PES count, so both must be compact in
    /// their respective logical ID spaces. Individual PES masks can interleave.
    pub fn from_registers(fs_gpc: u32, pes: [u32; 2], active_ltcs: u32) -> Result<Self, Error> {
        let tpcs = (fs_gpc & 0x1f) as u8;
        let zcull_banks = ((fs_gpc >> 16) & 0x1f) as u8;
        if !(1..=4).contains(&tpcs) {
            return Err(Error::TpcCount);
        }
        let pes = pes.map(|word| word as u8); // PES_TPC_ID_MASK.MASK is eight bits.
        let mask = (1u8 << tpcs) - 1;
        if pes[0] == 0
            || pes[0] & pes[1] != 0
            || pes[0] | pes[1] != mask
            || pes.iter().any(|p| p.count_ones() > 2)
        {
            return Err(Error::PesMasks);
        }
        if !(tpcs..=4).contains(&zcull_banks) {
            return Err(Error::ZcullBanks);
        }
        if !(1..=15).contains(&active_ltcs) {
            return Err(Error::LtcCount);
        }

        // In the R32 scoring function for one GPC, pixel throughput and
        // TPC balance are identical for every removal candidate. Only the
        // number of PES that survive differs. The driver's >= tie break
        // chooses the highest numbered eligible TPC.
        let mut remaining = mask;
        let mut order = [0; 4];
        for next in &mut order[..usize::from(tpcs)] {
            let mut best = (0, 0);
            for tpc in 0..tpcs {
                if remaining & (1 << tpc) != 0 {
                    let after = remaining & !(1 << tpc);
                    let survivors = pes.iter().filter(|&&p| p & after != 0).count();
                    best = best.max((survivors, tpc));
                }
            }
            *next = best.1;
            remaining &= !(1 << best.1);
        }
        Ok(Self {
            tpcs,
            pes,
            order,
            zcull_banks,
            ltcs: active_ltcs as u8,
        })
    }

    pub fn pes_masks(&self) -> [u8; 2] {
        self.pes
    }

    pub fn tpc_mask(&self) -> u8 {
        self.pes[0] | self.pes[1]
    }

    /// Logical SM membership with bits (2 * logical_tpc + sm_in_tpc).
    pub fn sm_mask(&self) -> u8 {
        ((1u16 << (2 * self.tpcs)) - 1) as u8
    }

    pub fn sm(&self, id: u8) -> Option<Sm> {
        let global_tpc = id / 2;
        if global_tpc >= self.tpcs {
            return None;
        }
        let logical_tpc = self.order[usize::from(global_tpc)];
        let bit = 1 << logical_tpc;
        let pes = usize::from(self.pes[0] & bit == 0);
        let earlier = if pes == 0 {
            0
        } else {
            self.pes[0].count_ones()
        };
        let rank = earlier + (self.pes[pes] & (bit - 1)).count_ones();
        Some(Sm {
            global_tpc,
            logical_tpc,
            pes: pes as u8,
            register_tpc: rank as u8,
            sm_in_tpc: id % 2,
        })
    }

    pub fn row_offset(&self) -> u32 {
        match self.tpcs {
            1 | 2 => 1,
            3 => 2,
            _ => 3,
        }
    }

    /// The ROP tile map contains a GPC ID for each active TPC. On Xavier
    /// all tiles select GPC zero. Z-cull uses a separate bank ordinal map.
    pub fn raster_tiles(&self) -> &[u8] {
        &[0; 4][..usize::from(self.tpcs)]
    }

    /// Z-cull initialization in device setup, before the software context list.
    /// Each callback receives a GPU BAR0 byte offset followed by its value.
    pub fn zcull_registers(&self, mut emit: impl FnMut(u32, u32)) {
        let n = u32::from(self.tpcs);
        let banks = u32::from(self.zcull_banks);
        let mut bank_map = 0;
        for tile in 0..n {
            bank_map |= tile << (4 * tile);
        }
        let tiles_per_row = if banks == 4 { n } else { 4 };
        let reciprocal = 0x0080_0000u32.div_ceil(n);
        emit(0x418980, bank_map);
        emit(0x500914, self.row_offset() << 8 | tiles_per_row);
        emit(0x500910, banks << 16 | n);
        emit(0x500918, reciprocal);
        emit(0x41bfd4, reciprocal);
    }

    /// Emit the topology portion of GR floorsweep in R32 order. The caller
    /// handles the preceding revision-specific register read/modify/writes.
    pub fn floorsweep_registers(&self, mut emit: impl FnMut(u32, u32)) {
        let n = u32::from(self.tpcs);
        let mut forward = 0;
        let mut inverse = 0;
        for sm in (0..2 * self.tpcs).filter_map(|id| self.sm(id)) {
            let tpc = u32::from(sm.register_tpc);
            let global = u32::from(sm.global_tpc);
            // R32 visits both SMs and writes the same TPC ID for each.
            emit(0x504608 + 0x800 * tpc, global);
            emit(0x500c10 + 4 * tpc, global);
            emit(0x504088 + 0x800 * tpc, global);
            let logical = u32::from(sm.logical_tpc);
            forward |= logical << (8 * global);
            inverse |= global << (8 * logical);
        }
        for i in 0..4 {
            let count = if i == 0 { n } else { 0 };
            emit(0x406028 + 4 * i, count);
            emit(0x405870 + 4 * i, count);
        }
        let map_cfg = self.row_offset() | n << 8;
        emit(0x418bb8, map_cfg);
        for addr in [0x418b08, 0x41bf00, 0x40780c] {
            emit(addr, 0); // Packed ROP tile GPC IDs
        }
        emit(0x41bfd0, map_cfg);
        for i in 0..5 {
            let mut coeff = 0;
            for byte in 0..4 {
                let exponent = 1 + i * 4 + byte;
                coeff |= ((1u32 << exponent) % n) << (8 * byte);
            }
            emit(0x41bfb0 + 4 * i, coeff);
        }
        emit(0x4078bc, map_cfg);
        // The asymmetric four-TPC skip case cannot occur with ≤2 TPC per PES.
        for i in 0..8 {
            emit(0x4064d0 + 4 * i, 0);
        }
        emit(0x405b00, 1 | n << 8);
        // Common init writes FBP count first. The GV11B hook subsequently
        // replaces the field at the same addresses with the active LTC count.
        emit(0x408850, 1);
        emit(0x408958, 1);
        emit(0x40a200, u32::from(self.tpc_mask()));
        emit(0x408850, u32::from(self.ltcs));
        emit(0x408958, u32::from(self.ltcs));
        emit(0x405b60, forward);
        for i in 0..16 {
            emit(0x405ba0 + 4 * i, if i == 0 { inverse } else { 0 });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_tpcs_with_interleaved_pes() {
        let top = Topology::from_registers(0x0004_0004, [0x5, 0xa], 2).unwrap();
        assert_eq!(
            (top.tpc_mask(), top.sm_mask(), top.row_offset()),
            (15, 255, 3)
        );
        assert_eq!(top.raster_tiles(), [0; 4]);
        let assignment = [(3, 1, 3), (2, 0, 1), (1, 1, 2), (0, 0, 0)];
        let mut expected = Vec::new();
        for (global, (logical, pes, reg)) in assignment.into_iter().enumerate() {
            for local in 0..2 {
                assert_eq!(
                    top.sm(2 * global as u8 + local),
                    Some(Sm {
                        global_tpc: global as u8,
                        logical_tpc: logical,
                        pes,
                        register_tpc: reg,
                        sm_in_tpc: local
                    })
                );
                let addr = u32::from(reg);
                expected.extend([
                    (0x504608 + 0x800 * addr, global as u32),
                    (0x500c10 + 4 * addr, global as u32),
                    (0x504088 + 0x800 * addr, global as u32),
                ]);
            }
        }
        expected.extend([
            (0x406028, 4),
            (0x405870, 4),
            (0x40602c, 0),
            (0x405874, 0),
            (0x406030, 0),
            (0x405878, 0),
            (0x406034, 0),
            (0x40587c, 0),
            (0x418bb8, 0x403),
            (0x418b08, 0),
            (0x41bf00, 0),
            (0x40780c, 0),
            (0x41bfd0, 0x403),
            (0x41bfb0, 2),
            (0x41bfb4, 0),
            (0x41bfb8, 0),
            (0x41bfbc, 0),
            (0x41bfc0, 0),
            (0x4078bc, 0x403),
        ]);
        expected.extend((0..8).map(|i| (0x4064d0 + 4 * i, 0)));
        expected.extend([
            (0x405b00, 0x401),
            (0x408850, 1),
            (0x408958, 1),
            (0x40a200, 15),
            (0x408850, 2),
            (0x408958, 2),
            (0x405b60, 0x00010203),
            (0x405ba0, 0x00010203),
        ]);
        expected.extend((1..16).map(|i| (0x405ba0 + 4 * i, 0)));
        let mut writes = Vec::new();
        top.floorsweep_registers(|a, v| writes.push((a, v)));
        assert_eq!(writes, expected);
        assert_eq!(top.sm(8), None);
    }

    #[test]
    fn favors_surviving_pes_before_using_highest_id_tiebreak() {
        let top = Topology::from_registers(0x40004, [3, 12], 1).unwrap();
        assert_eq!(
            [0, 2, 4, 6].map(|id| top.sm(id).unwrap().logical_tpc),
            [3, 1, 2, 0]
        );
    }

    #[test]
    fn three_tpc_raster_coefficients_and_zcull_banks() {
        let top = Topology::from_registers(0x30003, [0x3, 0x4], 1).unwrap();
        assert_eq!((top.sm_mask(), top.row_offset()), (0x3f, 2));
        let mut coeffs = Vec::new();
        top.floorsweep_registers(|a, v| {
            if (0x41bfb0..=0x41bfc0).contains(&a) {
                coeffs.push(v)
            }
        });
        assert_eq!(coeffs, [0x01020102; 5]);
        let mut writes = Vec::new();
        top.zcull_registers(|a, v| writes.push((a, v)));
        assert_eq!(
            writes,
            [
                (0x418980, 0x210),
                (0x500914, 0x204),
                (0x500910, 0x30003),
                (0x500918, 0x2aaaab),
                (0x41bfd4, 0x2aaaab)
            ]
        );
        let two = Topology::from_registers(0x40002, [3, 0], 1).unwrap();
        two.zcull_registers(|a, v| {
            if a == 0x500914 {
                assert_eq!(v, 0x102)
            }
        });
    }

    #[test]
    fn enumerates_all_supported_splits_and_rejects_inconsistent_counts() {
        for tpcs in 1u8..=4 {
            let mask = (1u8 << tpcs) - 1;
            for pes0 in 1..=mask {
                let pes1 = mask ^ pes0;
                if pes0.count_ones() > 2 || pes1.count_ones() > 2 {
                    continue;
                }
                let top = Topology::from_registers(
                    (4 << 16) | u32::from(tpcs),
                    [pes0.into(), pes1.into()],
                    1,
                )
                .unwrap();
                let mut registers = 0;
                let mut logical = 0;
                for global in 0..tpcs {
                    let s = top.sm(global * 2).unwrap();
                    registers |= 1u8 << s.register_tpc;
                    logical |= 1u8 << s.logical_tpc;
                    assert_eq!(top.sm(global * 2 + 1).unwrap().sm_in_tpc, 1);
                }
                assert_eq!((registers, logical), (mask, mask));
                assert!(top.sm(2 * tpcs).is_none());
            }
        }
        for (fs, pes, ltc, err) in [
            (0x40000, [0, 0], 1, Error::TpcCount),
            (0x40005, [3, 12], 1, Error::TpcCount),
            (0x40003, [3, 3], 1, Error::PesMasks),
            (0x40002, [1, 4], 1, Error::PesMasks),
            (0x40001, [0, 1], 1, Error::PesMasks),
            (0x40004, [7, 8], 1, Error::PesMasks),
            (0x20003, [3, 4], 1, Error::ZcullBanks),
            (0x50004, [3, 12], 1, Error::ZcullBanks),
            (0x40004, [3, 12], 0, Error::LtcCount),
            (0x40004, [3, 12], 16, Error::LtcCount),
        ] {
            assert_eq!(Topology::from_registers(fs, pes, ltc).unwrap_err(), err);
        }
    }
}
