//! Platform hooks for one polled GV11B engine with a pitched, uncompressed
//! color target. BAR0 offsets follow NVIDIA nvgpu R32.6.1, revision
//! 2c441a83d44857b71a599acfe76395942ea936bf.
//!
//! Read the ECC policy once with `preflight_ecc`. After device preparation,
//! run `priv_timeout`, `polled_reporting`, `scrub_ecc`, device exception
//! routing, then device context load. Pass `disable_gr_blcg` as the golden
//! replay clock-gating callback. The caller owns MC/GIC masking and polling.
//!
//! Linear PTEs and C397 COLOR_COMPRESSION=0 with depth/stencil disabled use
//! no ZBC entries or compression tags. R32 reserves hardware ZBC index zero
//! for uncompressed data (gk20a/gr_gk20a.h:180). Its default-table loader
//! installs nonzero entries for compressed color/depth/stencil surfaces.
//! The full Linux FB CBC hook also requires allocated comptag backing.
//! This path deliberately leaves those tables and the CBC base untouched.
//!
//! [ECC sequencing](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L4397-L4712),
//! [fuse reads](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/common/fuse/fuse_gp10b.c#L95-L104),
//! [PRI timeout](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/common/priv_ring/priv_ring_gm20b.c#L109-L117),
//! [GR clock gating](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/common/clock_gating/gv11b_gating_reglist.c#L199-L250).

use super::gr_device::{self, RegisterIo};
use super::gr_tables::Idle;
use super::gr_topology::Topology;

const FUSE_ECC: u32 = 0x021228;
const FUSE_OVERRIDE_DISABLE: u32 = 0x0213f0;
const FEATURE_ECC: u32 = 0x409658;
const FEATURE_ECC_1: u32 = 0x40965c;
const GR_INTR_EN: u32 = 0x40013c;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Read(u32),
    Write(u32),
    /// Legacy R32 and the generated GV11B register header select different
    /// effective instruction-cache policies for these feature overrides.
    IcacheOverride,
    /// The identified physical TPC still has active scrub task bits.
    ScrubTimeout(u32),
    Reporting(gr_device::Error),
}

fn read(io: &mut impl RegisterIo, addr: u32) -> Result<u32, Error> {
    io.read(addr)
        .filter(|&v| v != u32::MAX)
        .ok_or(Error::Read(addr))
}
fn write(io: &mut impl RegisterIo, addr: u32, value: u32) -> Result<(), Error> {
    io.write(addr, value)
        .then_some(())
        .ok_or(Error::Write(addr))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ecc {
    pub lrf: bool,
    pub l1_data: bool,
    pub l1_tag: bool,
    pub cbu: bool,
    pub icache: bool,
    /// Reported for the caller. The GR setup hook scrubs only SM memories.
    pub ltc: bool,
}

fn override_or_fuse(bits: u32, shift: u32, fuse: bool) -> bool {
    if bits & (8 << shift) != 0 {
        bits & (1 << shift) != 0
    } else {
        fuse
    }
}

fn icache_or_fuse(bits: u32, fuse: bool) -> bool {
    if bits & 0xa == 0xa {
        bits & 5 == 5
    } else {
        fuse
    }
}

/// Sample fuse mirrors and FECS feature configuration. No fuse, ECC mode or
/// feature override register is written. In the fuse-locked case the global
/// fuse determines every unit. With overrides enabled R32 uses ECC_1's bit
/// extractors on its ECC sample for I-cache. Compare with the register that
/// defines those fields and report any difference before starting a scrub.
pub fn preflight_ecc(io: &mut impl RegisterIo) -> Result<Ecc, Error> {
    let fuse = read(io, FUSE_ECC)? != 0;
    if read(io, FUSE_OVERRIDE_DISABLE)? != 0 {
        return Ok(Ecc {
            lrf: fuse,
            l1_data: fuse,
            l1_tag: fuse,
            cbu: fuse,
            icache: fuse,
            ltc: fuse,
        });
    }
    let bits = read(io, FEATURE_ECC)?;
    let icache = icache_or_fuse(bits, fuse);
    if icache != icache_or_fuse(read(io, FEATURE_ECC_1)?, fuse) {
        return Err(Error::IcacheOverride);
    }
    Ok(Ecc {
        lrf: override_or_fuse(bits, 0, fuse),
        l1_data: override_or_fuse(bits, 4, fuse),
        l1_tag: override_or_fuse(bits, 8, fuse),
        cbu: override_or_fuse(bits, 20, fuse),
        icache,
        ltc: override_or_fuse(bits, 12, fuse),
    })
}

/// Increase the two R32 PRI station timeouts before GR FIFO access.
pub fn priv_timeout(io: &mut impl RegisterIo) -> Result<(), Error> {
    write(io, 0x122354, 0x800)?;
    write(io, 0x128328, 0x800)
}

/// Install the device's normal ESR reports while GR interrupt delivery stays
/// masked. The parent MC/GIC routes must already be masked before startup.
/// This also handles a local mask inherited from earlier initialization.
pub fn polled_reporting(io: &mut impl RegisterIo) -> Result<(), Error> {
    struct Polled<'a, I>(&'a mut I);
    impl<I: RegisterIo> RegisterIo for Polled<'_, I> {
        fn read(&mut self, offset: u32) -> Option<u32> {
            self.0.read(offset)
        }
        fn write(&mut self, offset: u32, value: u32) -> bool {
            self.0
                .write(offset, if offset == GR_INTR_EN { 0 } else { value })
        }
        fn wait_idle(&mut self, which: Idle, max_us: u32) -> bool {
            self.0.wait_idle(which, max_us)
        }
    }
    write(io, GR_INTR_EN, 0)?;
    gr_device::enable_reporting(&mut Polled(io)).map_err(Error::Reporting)
}

/// Each enabled SM memory receives one broadcast scrub. R32 then checks
/// every active physical TPC in order, with a shared 1 ms retry budget for
/// each memory class. The adapter supplies a bounded 10 µs delay and may
/// return false if its outer deadline has expired.
pub fn scrub_ecc<I: RegisterIo>(
    io: &mut I,
    topology: &Topology,
    ecc: Ecc,
    mut delay_us: impl FnMut(&mut I, u32) -> bool,
) -> Result<(), Error> {
    let tpcs = topology.tpc_mask();
    for (enabled, broadcast, first_tpc, mask) in [
        (ecc.lrf, 0x419b54, 0x504354, 0xff),
        (ecc.l1_data, 0x419b68, 0x504368, 3),
        (ecc.l1_tag, 0x419e20, 0x504620, 0x33),
        (ecc.cbu, 0x419e34, 0x504634, 0xf),
        (ecc.icache, 0x419e48, 0x504648, 0xf),
    ] {
        if !enabled {
            continue;
        }
        write(io, broadcast, mask)?;
        let mut retries = 100;
        for tpc in 0..4 {
            if tpcs & (1 << tpc) == 0 {
                continue;
            }
            let offset = first_tpc + tpc * 0x800;
            while read(io, offset)? & mask != 0 {
                if retries == 0 || !delay_us(io, 10) {
                    return Err(Error::ScrubTimeout(offset));
                }
                retries -= 1;
            }
        }
    }
    Ok(())
}

// GR BLCG register offsets from NVIDIA's R32.6.1 gv11b_gating_reglist.c.
// Copyright (c) 2014-2020, NVIDIA CORPORATION. All rights reserved.
//
// Permission is hereby granted, free of charge, to any person obtaining a
// copy of this software and associated documentation files (the "Software"),
// to deal in the Software without restriction, including without limitation
// the rights to use, copy, modify, merge, publish, distribute, sublicense,
// and/or sell copies of the Software, and to permit persons to whom the
// Software is furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
// FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
// DEALINGS IN THE SOFTWARE.
const BLCG: [u32; 50] = [
    0x4041f0, 0x409890, 0x4098b0, 0x4078c0, 0x406000, 0x405860, 0x40590c, 0x408040, 0x407000,
    0x405bf0, 0x41a890, 0x41a8b0, 0x418500, 0x418608, 0x418688, 0x418718, 0x418828, 0x418bbc,
    0x418970, 0x418c70, 0x418cf0, 0x418d70, 0x418f0c, 0x418e0c, 0x419020, 0x419038, 0x418898,
    0x419868, 0x419c70, 0x419c80, 0x419c88, 0x419c90, 0x419c98, 0x419ca0, 0x419ca8, 0x419cb0,
    0x419a40, 0x419a48, 0x419a50, 0x419a58, 0x419a60, 0x419a68, 0x419a78, 0x419a80, 0x41be28,
    0x41bfe8, 0x41bed0, 0x408810, 0x408a80, 0x4089a8,
];

/// Apply the published "disable" column for BLCG-capable Xavier silicon.
/// R32 platform_gv11b_tegra.c:287-290 enables BLCG by default. For this
/// bring-up path, pass this callback to `gr_device::load_golden` to disable
/// GR block-level gating. Other clock and power controls are caller-owned.
pub fn disable_gr_blcg(io: &mut impl RegisterIo) -> bool {
    BLCG.iter().all(|&addr| io.write(addr, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, VecDeque};

    #[derive(Default)]
    struct Mock {
        values: BTreeMap<u32, u32>,
        pending: BTreeMap<u32, VecDeque<u32>>,
        reads: Vec<u32>,
        writes: Vec<(u32, u32)>,
        fail: Option<u32>,
    }
    impl RegisterIo for Mock {
        fn read(&mut self, a: u32) -> Option<u32> {
            self.reads.push(a);
            self.pending
                .get_mut(&a)
                .and_then(VecDeque::pop_front)
                .or_else(|| Some(self.values.get(&a).copied().unwrap_or(0)))
        }
        fn write(&mut self, a: u32, v: u32) -> bool {
            self.writes.push((a, v));
            self.fail != Some(a)
        }
        fn wait_idle(&mut self, _: Idle, _: u32) -> bool {
            panic!("unexpected idle wait")
        }
    }

    fn ecc(enabled: bool) -> Ecc {
        Ecc {
            lrf: enabled,
            l1_data: enabled,
            l1_tag: enabled,
            cbu: enabled,
            icache: enabled,
            ltc: enabled,
        }
    }
    fn topology() -> Topology {
        Topology::from_registers(0x40004, [5, 10], 2).unwrap()
    }

    #[test]
    fn preflight_uses_locked_fuse_or_independent_unit_overrides() {
        for locked in [0, 1] {
            for fuse in [0, 1] {
                let mut io = Mock::default();
                io.values
                    .extend([(FUSE_ECC, fuse), (FUSE_OVERRIDE_DISABLE, locked)]);
                assert_eq!(preflight_ecc(&mut io), Ok(ecc(fuse != 0)));
                assert!(io.writes.is_empty());
                assert_eq!(io.reads.len(), if locked != 0 { 2 } else { 4 });
            }
        }
        let mut io = Mock::default();
        // Disable LRF, LTC with overrides. Enable CBU, leave both L1 units at fuse=1.
        io.values
            .extend([(FUSE_ECC, 1), (FEATURE_ECC, (9 << 20) | (8 << 12) | 8)]);
        assert_eq!(
            preflight_ecc(&mut io),
            Ok(Ecc {
                lrf: false,
                ltc: false,
                ..ecc(true)
            })
        );
        io.values.insert(FUSE_ECC, 0);
        io.values.insert(FEATURE_ECC, (9 << 8) | (9 << 4) | 9);
        assert_eq!(
            preflight_ecc(&mut io),
            Ok(Ecc {
                l1_tag: true,
                l1_data: true,
                lrf: true,
                ..ecc(false)
            })
        );
        assert!(io.writes.is_empty());
    }

    #[test]
    fn instruction_cache_preflight_detects_differing_effective_overrides() {
        let mut io = Mock::default();
        for (ecc0, ecc1, expected) in [
            (0xf, 0xf, Ok(true)),
            (0xf, 0, Err(Error::IcacheOverride)),
            (0, 0xf, Err(Error::IcacheOverride)),
            (0xa, 0, Ok(false)),
            (0x3, 0, Ok(false)),
        ] {
            io.values
                .extend([(FEATURE_ECC, ecc0), (FEATURE_ECC_1, ecc1)]);
            assert_eq!(preflight_ecc(&mut io).map(|v| v.icache), expected);
        }
        io.values.insert(FEATURE_ECC_1, u32::MAX);
        assert_eq!(preflight_ecc(&mut io), Err(Error::Read(FEATURE_ECC_1)));
        assert!(io.writes.is_empty());
    }

    #[test]
    fn scrubs_only_enabled_sm_memories_and_checks_each_physical_tpc() {
        let mut io = Mock::default();
        // A value outside each task mask does not indicate a busy scrub.
        for i in 0..4 {
            io.values.insert(0x504620 + i * 0x800, 1 << 16);
        }
        io.pending.insert(0x504e20, [0x10, 0x20, 0].into());
        let mut elapsed = 0;
        scrub_ecc(
            &mut io,
            &topology(),
            Ecc {
                l1_tag: true,
                ltc: true,
                ..ecc(false)
            },
            |_, us| {
                elapsed += us;
                true
            },
        )
        .unwrap();
        assert_eq!(elapsed, 20);
        assert_eq!(io.writes, [(0x419e20, 0x33)]);
        assert_eq!(
            io.reads,
            [0x504620, 0x504e20, 0x504e20, 0x504e20, 0x505620, 0x505e20]
        );
        let mut io = Mock::default();
        scrub_ecc(&mut io, &topology(), ecc(true), |_, _| {
            panic!("unexpected delay")
        })
        .unwrap();
        assert_eq!(
            io.writes,
            [
                (0x419b54, 0xff),
                (0x419b68, 3),
                (0x419e20, 0x33),
                (0x419e34, 15),
                (0x419e48, 15)
            ]
        );
        assert_eq!(io.reads.len(), 20);
        let mut io = Mock::default();
        scrub_ecc(
            &mut io,
            &topology(),
            Ecc {
                ltc: true,
                ..ecc(false)
            },
            |_, _| false,
        )
        .unwrap();
        assert!(io.reads.is_empty() && io.writes.is_empty());
    }

    #[test]
    fn retry_budget_is_shared_across_tpcs_and_failure_stops_the_sequence() {
        let mut io = Mock::default();
        io.pending
            .insert(0x504354, [1; 90].into_iter().chain([0]).collect());
        io.values.insert(0x504b54, 4);
        let mut elapsed = 0;
        assert_eq!(
            scrub_ecc(&mut io, &topology(), ecc(true), |_, us| {
                elapsed += us;
                true
            }),
            Err(Error::ScrubTimeout(0x504b54))
        );
        assert_eq!(elapsed, 1000);
        assert_eq!(io.writes, [(0x419b54, 0xff)]);
        let mut io = Mock::default();
        io.values.insert(0x504354, 1);
        assert_eq!(
            scrub_ecc(&mut io, &topology(), ecc(true), |_, _| false),
            Err(Error::ScrubTimeout(0x504354))
        );
        io.values.insert(0x504354, u32::MAX);
        assert_eq!(
            scrub_ecc(&mut io, &topology(), ecc(true), |_, _| false),
            Err(Error::Read(0x504354))
        );
    }

    #[test]
    fn pri_and_diagnostic_hooks_leave_interrupt_delivery_masked() {
        let mut io = Mock::default();
        priv_timeout(&mut io).unwrap();
        assert_eq!(io.writes, [(0x122354, 0x800), (0x128328, 0x800)]);
        io.writes.clear();
        polled_reporting(&mut io).unwrap();
        assert_eq!(io.writes[0], (GR_INTR_EN, 0));
        assert!(io.writes.iter().all(|&(a, v)| a != GR_INTR_EN || v == 0));
        assert!(io.writes.contains(&(0x400500, 0x10001)));
        assert!(io.writes.contains(&(0x419ea8, 0x04c5eb76)));
        let mut io = Mock {
            fail: Some(GR_INTR_EN),
            ..Default::default()
        };
        assert_eq!(polled_reporting(&mut io), Err(Error::Write(GR_INTR_EN)));
        assert_eq!(io.writes, [(GR_INTR_EN, 0)]);
    }

    #[test]
    fn golden_blcg_disable_matches_pinned_register_list_and_stops_on_failure() {
        let mut io = Mock::default();
        assert!(disable_gr_blcg(&mut io));
        assert_eq!(io.writes.len(), 50);
        // FNV-1a of the R32 GR BLCG addresses encoded little endian, in order.
        let mut checksum = 0x811c9dc5u32;
        for (addr, value) in io.writes {
            assert_eq!(value, 0);
            for byte in addr.to_le_bytes() {
                checksum = (checksum ^ u32::from(byte)).wrapping_mul(0x01000193);
            }
        }
        assert_eq!(checksum, 0xb19a7549);
        let mut io = Mock {
            fail: Some(0x409890),
            ..Default::default()
        };
        assert!(!disable_gr_blcg(&mut io));
        assert_eq!(io.writes, [(0x4041f0, 0), (0x409890, 0)]);
    }
}
