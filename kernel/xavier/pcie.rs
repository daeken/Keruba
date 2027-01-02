//! Tegra194 C0 root port and its direct M.2 endpoint. CBoot has powered
//! the rails and the domain but normally gates the core clock on exit.
//! Only this port is reset. No bus scan, inbound windows, or MSI routing.
//! Register references: see the PCIe, P2U and DesignWare links in README.md.
use super::bpmp::{self, C0_CLOCK, C0_POWER, Channel, Io, Reset};
use super::storage_map::{APPL, ATU, BUS_MEM, DBI, MEM, P2U};

#[cfg(any(test, feature = "xavier-capture"))]
#[path = "pcie/c5.rs"]
pub mod c5;

const CONFIG: usize = DBI + 0x20000;
const BDF: u32 = 1 << 24; // bus one, device zero, function zero
const ROOT_ID: u32 = 0x1ad0_10de;
const MIB: usize = 1 << 20;
const ATU_ENABLE: u32 = 1 << 31;
const LINK: usize = APPL + 0xcc;
const PIN: usize = APPL;
const CTRL: usize = APPL + 4;
const PERST_N: u32 = 1;
const LTSSM: u32 = 1 << 7;
const COMMAND: usize = 4;
const INTX_DISABLE: u16 = 1 << 10;
const MASTER: u16 = 4;
const MEMORY: u16 = 2;
const BAR0: usize = 0x10;
const BAR1: usize = 0x14;

pub trait Host: Io {
    /// PCI configuration writes must leave adjacent W1C status bits alone.
    fn write16(&mut self, pa: usize, val: u16);
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Firmware(bpmp::Error),
    Power(u32),
    Clock,
    Root(u32),
    Link(u32),
    Window,
    Endpoint(u32),
    Class(u32),
    Bar,
    Config,
}

impl From<bpmp::Error> for Error {
    fn from(e: bpmp::Error) -> Self {
        Self::Firmware(e)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Endpoint {
    pub id: u32,
    pub bytes: usize,
}

fn modify(hw: &mut impl Io, address: usize, clear: u32, set: u32) {
    let old = hw.read(address);
    hw.write(address, (old & !clear) | set);
}

/// Start the C0 controller from the firmware handoff. The caller has
/// already checked the DT clock, reset and lane assignments.
pub fn open(
    hw: &mut impl Host,
    fw: &mut Channel,
    mut trace: impl FnMut(&[u8], u32),
) -> Result<Endpoint, Error> {
    let domain = fw.power(hw, C0_POWER)?;
    if domain != 1 {
        return Err(Error::Power(domain));
    }
    trace(b"PCIe C0 power", domain);
    fw.c0_uphy(hw)?;
    if !fw.clock_enabled(hw, C0_CLOCK)? {
        fw.c0_clock(hw)?;
    }
    if !fw.clock_enabled(hw, C0_CLOCK)? || fw.rate(hw, C0_CLOCK)? != 500_000_000 {
        return Err(Error::Clock);
    }
    trace(b"PCIe C0 clock Hz", 500_000_000);
    fw.reset(hw, Reset::Core, true)?;
    fw.reset(hw, Reset::Apb, true)?;
    hw.delay_us(20);
    fw.reset(hw, Reset::Apb, false)?;
    hw.delay_us(20);
    trace(b"PCIe C0 APPL", hw.read(CTRL));
    setup(hw);
    fw.reset(hw, Reset::Core, false)?;
    hw.delay_us(100);
    let root = hw.read(DBI);
    trace(b"PCIe C0 root", root);
    if root != ROOT_ID {
        return Err(Error::Root(root));
    }
    train(hw)?;
    trace(b"PCIe C0 link", hw.read(LINK));
    if let Some(cap) = capability(hw, DBI, 0x10) {
        trace(b"PCIe link status", hw.read(cap + 0x10) >> 16);
    }
    configure(hw, trace)
}

fn setup(hw: &mut impl Io) {
    // Assert endpoint reset. Hold CLKREQ# low on this kit where the
    // sideband is not routed. Stay out of ASPM until it is supported.
    modify(hw, PIN, PERST_N | (1 << 3), 1 << 2);
    for lane in 0..4 {
        let a = P2U + (lane << 16);
        modify(hw, a + 0xc0, 1, 2);
        modify(hw, a + 0xc4, 0, 2);
        modify(hw, a + 0xa4, 0xffff, 160);
    }
    hw.write(APPL + 0x100, 4); // root port
    hw.write(APPL + 0x104, DBI as u32);
    hw.write(APPL + 0x108, ATU as u32);
    hw.write(APPL + 0x114, 0);
    modify(hw, APPL + 0x110, 15 << 10, 3 << 10);
    modify(hw, CTRL, LTSSM, 1 << 6);
    hw.barrier();
}

fn train(hw: &mut impl Host) -> Result<(), Error> {
    // Hardware supports x8, but C0 on this carrier has four P2Us.
    // Enable the DLL, select lanes 0..3 and request directed speed change.
    modify(
        hw,
        DBI + 0x710,
        (0x3f << 16) | (1 << 7),
        (7 << 16) | (1 << 5),
    );
    modify(hw, DBI + 0x80c, 0x1f << 8, (4 << 8) | (1 << 17));
    hw.write(DBI + 0x18, 0x0001_0100);
    hw.write(DBI + 0x20, ((BUS_MEM as u32) >> 16) | BUS_MEM as u32);
    hw.write(DBI + 0x24, 0x0000_fff0); // close prefetchable window
    hw.write16(DBI + COMMAND, INTX_DISABLE | MASTER | MEMORY);
    hw.barrier();
    hw.delay_us(1000);
    modify(hw, CTRL, 0, LTSSM);
    hw.barrier();
    modify(hw, PIN, 0, PERST_N);
    hw.barrier();
    hw.delay_us(100_000);
    for _ in 0..1000 {
        if hw.read(LINK) & 1 != 0 {
            hw.delay_us(100_000);
            if hw.read(LINK) & 1 != 0 {
                for lane in 0..4 {
                    modify(hw, P2U + (lane << 16) + 0x74, 0, 1 << 13);
                }
                return Ok(());
            }
        }
        hw.delay_us(1000);
    }
    Err(Error::Link(hw.read(APPL + 0xd0)))
}

// Both windows lie entirely within one 4 GiB slice. The config target
// encodes a direct type-zero transaction, not a memory address.
fn window(
    hw: &mut impl Io,
    region: usize,
    base: usize,
    size: usize,
    target: u32,
    kind: u32,
) -> Result<(), Error> {
    let a = region;
    let last = base + size - 1;
    hw.write(a + 4, 0);
    hw.barrier();
    if hw.read(a + 4) & ATU_ENABLE != 0 {
        return Err(Error::Window);
    }
    hw.write(a + 8, base as u32);
    hw.write(a + 12, (base >> 32) as u32);
    hw.write(a + 16, last as u32);
    hw.write(a + 32, (last >> 32) as u32);
    hw.write(a + 20, target);
    hw.write(a + 24, 0);
    hw.write(a, kind);
    hw.barrier();
    hw.write(a + 4, ATU_ENABLE);
    hw.barrier();
    for _ in 0..100 {
        if hw.read(a + 4) & ATU_ENABLE != 0 {
            if hw.read(a + 8) != base as u32
                || hw.read(a + 12) != (base >> 32) as u32
                || hw.read(a + 16) != last as u32
                || hw.read(a + 20) != target
            {
                return Err(Error::Window);
            }
            return Ok(());
        }
        hw.delay_us(10);
    }
    Err(Error::Window)
}

fn capability(hw: &mut impl Io, cfg: usize, id: u8) -> Option<usize> {
    if hw.read(cfg + 4) & (1 << 20) == 0 {
        return None;
    }
    let mut ptr = hw.read(cfg + 0x34) as u8;
    for _ in 0..48 {
        if ptr < 0x40 || ptr & 3 != 0 {
            break;
        }
        let h = hw.read(cfg + usize::from(ptr));
        if h as u8 == id {
            return Some(cfg + usize::from(ptr));
        }
        ptr = (h >> 8) as u8;
    }
    None
}

fn configure(hw: &mut impl Host, mut trace: impl FnMut(&[u8], u32)) -> Result<Endpoint, Error> {
    window(hw, ATU, CONFIG, 0x20000, BDF, 4)?;
    let mut id = hw.read(CONFIG);
    for _ in 0..100 {
        if id != 0xffff0001 {
            break;
        }
        hw.delay_us(1000);
        id = hw.read(CONFIG);
    }
    trace(b"PCIe 01:00.0 id", id);
    if matches!(id as u16, 0 | 1 | 0xffff) {
        return Err(Error::Endpoint(id));
    }
    let class = hw.read(CONFIG + 8);
    trace(b"PCIe 01:00.0 class", class);
    if class >> 8 != 0x010802 || hw.read(CONFIG + 12) & 0x007f_0000 != 0 {
        return Err(Error::Class(class));
    }
    hw.write16(CONFIG + COMMAND, INTX_DISABLE);
    hw.barrier();
    if hw.read(CONFIG + COMMAND) & 7 != 0 {
        return Err(Error::Config);
    }
    // A hardware reset must leave MSI and MSI-X disabled.
    for (cap, bit) in [(5, 16), (0x11, 31)] {
        if let Some(p) = capability(hw, CONFIG, cap) {
            if hw.read(p) & (1 << bit) != 0 {
                return Err(Error::Config);
            }
        }
    }
    let flags = hw.read(CONFIG + BAR0) & 15;
    if flags != 4 {
        return Err(Error::Bar);
    }
    hw.write(CONFIG + BAR0, u32::MAX);
    hw.write(CONFIG + BAR1, u32::MAX);
    hw.barrier();
    let lower = hw.read(CONFIG + BAR0) & !15;
    let upper = hw.read(CONFIG + BAR1);
    let bytes = lower.wrapping_neg() as usize;
    trace(b"NVMe BAR0 bytes", bytes as u32);
    if upper != u32::MAX || !bytes.is_power_of_two() || !(8192..=MIB).contains(&bytes) {
        return Err(Error::Bar);
    }
    window(hw, ATU + 512, MEM, MIB, BUS_MEM as u32, 0)?;
    hw.write(CONFIG + BAR1, 0);
    hw.write(CONFIG + BAR0, BUS_MEM as u32);
    hw.barrier();
    if hw.read(CONFIG + BAR0) != (BUS_MEM as u32 | flags) || hw.read(CONFIG + BAR1) != 0 {
        return Err(Error::Bar);
    }
    hw.write16(CONFIG + COMMAND, INTX_DISABLE | MEMORY);
    hw.barrier();
    if hw.read(CONFIG + COMMAND) & 7 != u32::from(MEMORY) {
        return Err(Error::Config);
    }
    Ok(Endpoint { id, bytes })
}

impl Endpoint {
    /// Only allow DMA from a reset controller with queues still disabled.
    pub fn master(&self, hw: &mut impl Host, enable: bool) -> Result<(), Error> {
        if hw.read(LINK) & 1 == 0 || hw.read(CONFIG) != self.id {
            return Err(Error::Config);
        }
        if enable && (hw.read(MEM + 0x14) & 1 != 0 || hw.read(MEM + 0x1c) & 1 != 0) {
            return Err(Error::Config);
        }
        let command = INTX_DISABLE | MEMORY | if enable { MASTER } else { 0 };
        hw.write16(CONFIG + COMMAND, command);
        hw.barrier();
        if hw.read(CONFIG + COMMAND) as u16 & 7 != command & 7 {
            return Err(Error::Config);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "pcie/tests.rs"]
mod tests;
