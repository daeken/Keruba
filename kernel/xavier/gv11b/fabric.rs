//! Acquire the memory fabric, one scheduler and the independent CE.
//! All register writes are confined to a fresh power-domain lifetime.
//! See NVIDIA R32 mc_gm20b.c, priv_ring_gm20b.c and fifo_gv11b.c.
use super::{BASE, Error, Event, Io, Result, top};

const ENABLE_PB: usize = BASE + 0x204;
const RING_COMMAND: usize = BASE + 0x12004c;
const DECODE: usize = BASE + 0x122204;
const CE2: u32 = 1 << 21;
// The Xavier hub and L2 are already available on power-up. Their
// desktop MC enable bits do not latch on this kit.
const OWNED: u32 = top::PFIFO | CE2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    InUse,
    Route,
    Fifo,
    Memory,
    Copy,
    Bus,
    Restore,
}

/// No code may turn a variable reset bit from TOP into a register write.
/// Admit the single asynchronous route supported by the channel driver.
fn supported(route: top::Route) -> bool {
    let e = route.copy;
    route.graphics.runlist == 0
        && e.runlist == 1
        && e.id == 1
        && e.instance == 2
        && e.reset == 21
        && e.base == 0x104000
}

fn serving(map: [u32; 3]) -> Option<u8> {
    let mut dma = None;
    for (index, mask) in map.into_iter().enumerate() {
        if mask & 2 != 0 {
            if mask != 2 || dma.is_some() {
                return None;
            }
            dma = Some(index as u8);
        }
    }
    dma
}

fn observe(hw: &mut impl Io, offset: usize, report: &mut impl FnMut(Event)) -> u32 {
    let value = hw.read(BASE + offset);
    report(Event::Register(offset, value));
    value
}

fn enable(hw: &mut impl Io, value: u32, report: &mut impl FnMut(Event)) -> u32 {
    hw.write(top::ENABLE, value);
    hw.barrier();
    let enabled = observe(hw, 0x200, report);
    hw.delay_us(20);
    enabled
}

pub(super) struct Active {
    pub(super) stream: super::submit::Stream,
    restore: Restore,
}

struct Restore {
    saved: u32,
    saved_pb: u32,
    decode: u32,
}

impl Active {
    pub(super) fn close(self, hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<()> {
        let result = self.stream.close(hw, report);
        self.restore.finish(hw, report)?;
        result
    }
}

pub(super) fn open(
    hw: &mut impl Io,
    route: top::Route,
    inventory: bool,
    dma: super::arena::Addresses,
    seed: u32,
    report: &mut impl FnMut(Event),
) -> Result<Active> {
    if !supported(route) {
        return Err(Error::Fabric(Fault::Route));
    }
    let saved = hw.read(top::ENABLE);
    if saved & OWNED != 0 {
        return Err(Error::Fabric(Fault::InUse));
    }
    let saved_pb = observe(hw, 0x204, report);
    let decode = hw.read(DECODE);
    report(Event::Register(0x122204, decode));
    // Start the on-chip register fabric before accessing PFIFO and FB.
    hw.write(RING_COMMAND, 4);
    hw.write(DECODE, 2);
    hw.barrier();
    observe(hw, 0x122204, report);
    let result = (|| {
        let active = enable(hw, saved | top::PFIFO, report);
        if active & top::PFIFO == 0 {
            return Err(Error::Fabric(Fault::Fifo));
        }
        let config = observe(hw, 0x2004, report);
        let channels = observe(hw, 0x2008, report);
        if config & 255 != 3 || channels == 0 || channels > 512 {
            return Err(Error::Fabric(Fault::Fifo));
        }
        let map = top::pbdma(hw);
        report(Event::Pbdma(map));
        let pbdma = serving(map).ok_or(Error::Fabric(Fault::Route))?;
        report(Event::Dma(pbdma));
        if pbdma != 2 || saved_pb & (1 << pbdma) == 0 {
            return Err(Error::Fabric(Fault::Route));
        }
        let ltc = observe(hw, 0x100800, report);
        let mmu_ltc = observe(hw, 0x100ec0, report);
        let mmu = observe(hw, 0x100c80, report);
        for offset in [0x100a20, 0x100e60, 0x1710, 0x1714, 0x2100, 0x2630] {
            observe(hw, offset, report);
        }
        if ltc & 31 == 0 || mmu_ltc & 31 == 0 || mmu & 0xff0000 == 0 {
            return Err(Error::Fabric(Fault::Memory));
        }
        if inventory {
            report(Event::Reservation(super::reservation::measure(hw)));
        }
        // CE was held in reset since power-on. The R32 reset delay is
        // longer for the copy engines than for the rest of PFIFO.
        hw.delay_us(500);
        if enable(hw, active | CE2, report) & CE2 == 0 {
            return Err(Error::Fabric(Fault::Copy));
        }
        let pce = observe(hw, 0x104028, report);
        observe(hw, 0x104510, report);
        observe(hw, 0x104514, report);
        if pce == 0 || pce.count_ones() > 3 {
            return Err(Error::Fabric(Fault::Copy));
        }
        let bus = observe(hw, 0x1100, report);
        let sys = observe(hw, 0x120058, report);
        let gpc = observe(hw, 0x12005c, report);
        if (bus & 14) | sys | gpc != 0 {
            return Err(Error::Fabric(Fault::Bus));
        }
        super::submit::Stream::open(hw, pbdma, dma, seed, report)
    })();
    let restore = Restore {
        saved,
        saved_pb,
        decode,
    };
    match result {
        Ok(stream) => Ok(Active { stream, restore }),
        Err(e) => {
            restore.finish(hw, report)?;
            Err(e)
        }
    }
}

impl Restore {
    fn finish(self, hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<()> {
        // Withdraw engine enables even on an unsuccessful bind or stop.
        // DMA ownership stays with the driver until confirmed power-off.
        let Self {
            saved,
            saved_pb,
            decode,
        } = self;
        let after = enable(hw, saved, report);
        hw.delay_us(500);
        hw.write(DECODE, decode);
        hw.barrier();
        if after != saved || hw.read(DECODE) != decode || hw.read(ENABLE_PB) != saved_pb {
            return Err(Error::Fabric(Fault::Restore));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn need_a_single_unshared_pbdma_for_runlist_one() {
        assert_eq!(serving([1, 2, 1]), Some(1));
        assert_eq!(serving([1, 1, 2]), Some(2));
        for map in [[1, 1, 1], [1, 3, 1], [1, 2, 2], [0, 0, u32::MAX]] {
            assert_eq!(serving(map), None);
        }
    }
}
