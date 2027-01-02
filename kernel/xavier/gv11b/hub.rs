//! Coherent GPU-internal BAR2 on GV11B. No CPU mapping of the aperture.
//! Register layout follows NVIDIA R32 bus_gp10b.c, fb_gm20b.c, and
//! hw_fb_gv11b.h. Root-scoped invalidation follows Nouveau vmmgp100.c.
use super::{BASE, Io, arena::Addresses};

const BIND: usize = BASE + 0x1710;
const BAR2: usize = BASE + 0x1714;
const BAR2_BUSY: u32 = 0xc;
const VIRTUAL: u32 = 1 << 31;
const BAR2_MASK: u32 = 0xbfff_ffff;
const FLUSH: usize = BASE + 0x70000;
const WRITETHROUGH: usize = BASE + 0x70010;
#[cfg(any(test, keruba_gv11b_gr))]
const INVALIDATE: usize = BASE + 0x70004;
const CTRL: usize = BASE + 0x100c80;
const ADDRESS: [usize; 3] = [BASE + 0x100c10, BASE + 0x100ccc, BASE + 0x100cc8];
const ROOT: usize = BASE + 0x100cb8;
const ROOT_HI: usize = BASE + 0x100cec;
const TRIGGER: usize = BASE + 0x100cbc;
const INTR: usize = BASE + 0x100a20;
const FAULT: usize = BASE + 0x100e60;
const BUS: usize = BASE + 0x1100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Busy,
    Bind,
    Unbind,
    Flush,
    Writeback,
    TlbSpace,
    TlbDrain,
    Status,
    Restore,
}

type Result<T> = core::result::Result<T, Error>;

fn poll(hw: &mut impl Io, addr: usize, check: impl Fn(u32) -> bool) -> bool {
    hw.barrier();
    for _ in 0..1000 {
        if check(hw.read(addr)) {
            return true;
        }
        hw.delay_us(5);
    }
    false
}

fn invalidate(hw: &mut impl Io, root: u32, hub: bool) -> Result<()> {
    if !poll(hw, CTRL, |v| v & 0xff0000 != 0) {
        return Err(Error::TlbSpace);
    }
    // Only the named coherent PDB. All VA within this root, no ALL_PDB.
    hw.write(ROOT, (root >> 8) | 2);
    hw.write(ROOT_HI, 0);
    hw.barrier();
    hw.write(TRIGGER, 0x8000_0001 | if hub { 4 } else { 0 });
    if !poll(hw, CTRL, |v| v & 0x8000 != 0) {
        return Err(Error::TlbDrain);
    }
    Ok(())
}

fn flush(hw: &mut impl Io, reg: usize) -> Result<()> {
    hw.barrier();
    hw.write(reg, 1);
    if !poll(hw, reg, |v| v & 3 == 0) {
        return Err(if reg == FLUSH {
            Error::Flush
        } else {
            Error::Writeback
        });
    }
    hw.barrier();
    Ok(())
}

/// Single-owner Xavier GR context transfer with all queue work drained.
/// Match gv11b_mm_l2_flush(true) in R32 (no BAR1 on this SoC).
#[cfg(any(test, keruba_gv11b_gr))]
pub fn synchronize_graphics(hw: &mut impl Io) -> Result<()> {
    cache_control(hw, true, true, false)
}

/// Drain writes around L2 maintenance. GV11B has no BAR1 mapping.
/// https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/mm_gv11b.c#L206-L218
#[cfg(any(test, keruba_gv11b_gr))]
pub fn cache_control(hw: &mut impl Io, l2: bool, invalidate: bool, fb: bool) -> Result<()> {
    if l2 {
        flush(hw, FLUSH)?;
        flush(hw, WRITETHROUGH)?;
        if invalidate {
            flush(hw, INVALIDATE)?;
        }
        flush(hw, FLUSH)?;
    }
    if fb {
        flush(hw, FLUSH)?;
    }
    clean(hw)
}

#[cfg(any(test, keruba_gv11b_gr))]
pub fn graphics_root(hw: &mut impl Io, root: u32) -> Result<()> {
    flush(hw, FLUSH)?;
    invalidate(hw, root, false)?;
    clean(hw)
}

pub fn clean(hw: &mut impl Io) -> Result<()> {
    if hw.read(BUS) & 14 != 0
        || hw.read(INTR) & 0xfc00_0000 != 0
        || hw.read(FAULT) & 0xc000_0000 != 0
    {
        return Err(Error::Status);
    }
    Ok(())
}

pub struct Hub {
    previous: u32,
    scratch: [u32; 3],
}

impl Hub {
    /// Only accepted for a fresh, unbound aperture on an owned device.
    pub fn claim(hw: &mut impl Io) -> Result<Self> {
        let previous = hw.read(BAR2);
        if previous & VIRTUAL != 0 || hw.read(BIND) & BAR2_BUSY != 0 {
            return Err(Error::Busy);
        }
        clean(hw)?;
        Ok(Self {
            previous,
            scratch: ADDRESS.map(|r| hw.read(r)),
        })
    }

    /// Caller owns the pinned arena until the power domain has shut down.
    pub fn attach(&self, hw: &mut impl Io, a: Addresses) -> Result<()> {
        hw.barrier();
        let values = [
            a.flush >> 8,
            (a.scratch_read >> 8) | 2,
            (a.scratch_write >> 8) | 2,
        ];
        for (addr, value) in ADDRESS.into_iter().zip(values) {
            hw.write(addr, value);
        }
        hw.barrier();
        let ptr = VIRTUAL | 2 << 28 | a.bar2_ramin >> 12;
        hw.write(BAR2, ptr);
        if !poll(hw, BIND, |v| v & BAR2_BUSY == 0) || hw.read(BAR2) & BAR2_MASK != ptr {
            return Err(Error::Bind);
        }
        // R32 issues two FB barriers following the bind.
        flush(hw, FLUSH)?;
        flush(hw, FLUSH)?;
        invalidate(hw, a.bar2_root, true)?;
        invalidate(hw, a.channel_root, false)?;
        clean(hw)
    }

    /// Only after removing all channel users of both address spaces.
    pub fn drain(&self, hw: &mut impl Io) -> Result<()> {
        flush(hw, FLUSH)?;
        flush(hw, WRITETHROUGH)?;
        clean(hw)
    }

    pub fn detach(self, hw: &mut impl Io) -> Result<()> {
        // No MMU fault queues were installed in the aperture.
        if !poll(hw, FAULT, |v| v & (1 << 30) == 0) {
            return Err(Error::Busy);
        }
        hw.write(BAR2, self.previous);
        if !poll(hw, BIND, |v| v & BAR2_BUSY == 0) || hw.read(BAR2) != self.previous {
            return Err(Error::Unbind);
        }
        for (addr, value) in ADDRESS.into_iter().zip(self.scratch) {
            hw.write(addr, value);
        }
        hw.barrier();
        if ADDRESS.map(|r| hw.read(r)) != self.scratch {
            return Err(Error::Restore);
        }
        clean(hw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Device {
        regs: BTreeMap<usize, u32>,
        elapsed: u32,
        writes: Vec<(usize, u32)>,
    }
    impl Io for Device {
        fn read(&mut self, p: usize) -> u32 {
            *self.regs.get(&p).unwrap_or(&0)
        }
        fn write(&mut self, p: usize, v: u32) {
            self.writes.push((p, v));
            if p != FLUSH && p != WRITETHROUGH && p != INVALIDATE {
                self.regs.insert(p, v);
            }
        }
        fn barrier(&mut self) {}
        fn delay_us(&mut self, us: u32) {
            self.elapsed += us;
        }
    }

    #[test]
    fn cache_requests_preserve_order_and_fail_closed_on_stalled_l2() {
        let mut hw = Device::default();
        cache_control(&mut hw, false, false, true).unwrap();
        assert_eq!(hw.writes, [(FLUSH, 1)]);
        hw.writes.clear();
        cache_control(&mut hw, true, false, false).unwrap();
        assert_eq!(hw.writes, [(FLUSH, 1), (WRITETHROUGH, 1), (FLUSH, 1)]);
        hw.writes.clear();
        cache_control(&mut hw, true, true, true).unwrap();
        assert_eq!(
            hw.writes,
            [
                (FLUSH, 1),
                (WRITETHROUGH, 1),
                (INVALIDATE, 1),
                (FLUSH, 1),
                (FLUSH, 1)
            ]
        );
        hw.writes.clear();
        hw.regs.insert(WRITETHROUGH, 3);
        assert_eq!(
            cache_control(&mut hw, true, true, true),
            Err(Error::Writeback)
        );
        assert_eq!(hw.writes, [(FLUSH, 1), (WRITETHROUGH, 1)]);
        assert_eq!(hw.elapsed, 5000);
    }

    #[test]
    fn coherent_bind_invalidates_only_owned_roots_and_restores_previous_state() {
        let mut hw = Device::default();
        hw.regs.insert(CTRL, 0x0820_8001);
        hw.regs.insert(BAR2, 0x4000_0000);
        let owned = Hub::claim(&mut hw).unwrap();
        let mut arena = super::super::arena::Arena::ZERO;
        let a = arena.prepare(0x8200_0000, 11).unwrap();
        owned.attach(&mut hw, a).unwrap();
        assert_eq!(hw.read(BAR2), 0xa008_2003);
        assert_eq!(&hw.writes[4..6], &[(FLUSH, 1), (FLUSH, 1)]);
        assert_eq!(
            &hw.writes[6..],
            &[
                (ROOT, a.bar2_root >> 8 | 2),
                (ROOT_HI, 0),
                (TRIGGER, 0x8000_0005),
                (ROOT, a.channel_root >> 8 | 2),
                (ROOT_HI, 0),
                (TRIGGER, 0x8000_0001)
            ]
        );
        owned.drain(&mut hw).unwrap();
        owned.detach(&mut hw).unwrap();
        assert_eq!(hw.read(BAR2), 0x4000_0000);
        assert_eq!(ADDRESS.map(|r| hw.read(r)), [0; 3]);
    }

    #[test]
    fn refuses_live_memory_or_a_stalled_handshake() {
        let mut hw = Device::default();
        hw.regs.insert(BAR2, VIRTUAL);
        assert!(matches!(Hub::claim(&mut hw), Err(Error::Busy)));
        assert_eq!(
            invalidate(&mut hw, 0x8300_0000, false),
            Err(Error::TlbSpace)
        );
        assert_eq!(hw.elapsed, 5000);
        assert!(hw.writes.is_empty());
        hw.regs.insert(CTRL, 0x0010_0000);
        assert_eq!(
            invalidate(&mut hw, 0x8300_0000, false),
            Err(Error::TlbDrain)
        );
        hw.regs.insert(INTR, 1 << 31);
        assert_eq!(clean(&mut hw), Err(Error::Status));
    }
}
