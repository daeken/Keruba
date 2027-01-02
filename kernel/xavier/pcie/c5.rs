//! P2822 PCIe slot and its direct Elgato HD60 Pro endpoint. C5 uses the
//! NVHS lanes selected by firmware. Only its own power domain, clock,
//! resets and outbound windows participate in this handoff.
use super::super::bpmp::{self, C5_CLOCK, C5_POWER, Channel, Reset};
use super::super::storage_map::c5::{
    APPL, ATU, BAR0, BAR0_SIZE, BAR5, BAR5_SIZE, BUS_BAR0, CONFIG, DBI, P2U, REFCLK_SEL, SLOT_3V3,
    SLOT_12V,
};
use super::{
    BDF, COMMAND, Host, INTX_DISABLE, Io, LTSSM, MASTER, MEMORY, PERST_N, ROOT_ID, capability,
    modify, window,
};

const CORE_HZ: u32 = 500_000_000;
const PIN: usize = APPL;
const CTRL: usize = APPL + 4;
const LINK: usize = APPL + 0xcc;
const DEBUG: usize = APPL + 0xd0;
const CFG_WINDOW: usize = ATU;
const MEM_WINDOW: usize = ATU + 512;
const ID: u32 = 0x0380_12ab;
const SUBSYSTEM: u32 = 0x0006_1cfa;
const CLASS: u32 = 0x0480_0000;
const EP_BAR0: usize = CONFIG + 0x10;
const EP_BAR5: usize = CONFIG + 0x24;
const BUS_BAR5: usize = BUS_BAR0 + BAR0_SIZE;
const LAST_BAR_BYTE: usize = BUS_BAR5 + BAR5_SIZE - 1;
const CONFIG_ONLY: u16 = INTX_DISABLE;
const MEMORY_ONLY: u16 = INTX_DISABLE | MEMORY;
const DMA_ENABLED: u16 = MEMORY_ONLY | MASTER;
const DLL_ACTIVE: u32 = 1 << 13;
const WIDTH_SPEED_MASK: u32 = 0x3ff;
const GEN1_X1: u32 = 0x11;

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Firmware(bpmp::Error),
    Power(u32),
    Clock(u64),
    Gpio(usize),
    Root(u32),
    Link(u32),
    LinkStatus(u32),
    Window,
    Endpoint(u32),
    Identity { class: u32, subsystem: u32 },
    Bar(usize, u32),
    Config,
}

impl From<bpmp::Error> for Error {
    fn from(error: bpmp::Error) -> Self {
        Self::Firmware(error)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Endpoint {
    pub id: u32,
    pub subsystem: u32,
    pub class: u32,
    pub link_status: u32,
}

/// Start C5 with the slot rails enabled and the known endpoint in polled
/// mode. The caller owns the MMIO admitted by storage_map::c5::valid.
pub fn open(
    hw: &mut impl Host,
    fw: &mut Channel,
    mut trace: impl FnMut(&[u8], u32),
) -> Result<Endpoint, Error> {
    enable_controller(hw, fw, &mut trace)?;
    fw.reset(hw, Reset::C5Core, true)?;
    fw.reset(hw, Reset::C5Apb, true)?;
    hw.delay_us(20);
    fw.reset(hw, Reset::C5Apb, false)?;
    hw.delay_us(20);

    setup(hw)?;
    fw.reset(hw, Reset::C5Core, false)?;
    hw.delay_us(100);
    let root = hw.read(DBI);
    trace(b"PCIe C5 root", root);
    if root != ROOT_ID {
        stop_link(hw);
        return Err(Error::Root(root));
    }

    let result = train(hw, &mut trace)
        .and_then(|(root_cap, status)| configure(hw, root_cap, status, &mut trace));
    if result.is_err() {
        let _ = command(hw, DBI, CONFIG_ONLY);
        hw.write(CFG_WINDOW + 4, 0);
        hw.write(MEM_WINDOW + 4, 0);
        stop_link(hw);
    }
    result
}

fn enable_controller(
    hw: &mut impl Io,
    fw: &mut Channel,
    trace: &mut impl FnMut(&[u8], u32),
) -> Result<(), Error> {
    let mut power = fw.power(hw, C5_POWER)?;
    if power == 0 {
        fw.enable_c5_power(hw)?;
        hw.delay_us(100);
        power = fw.power(hw, C5_POWER)?;
    }
    if power != 1 {
        return Err(Error::Power(power));
    }
    trace(b"PCIe C5 power", power);

    // Tegra194 C5 uses the firmware-selected NVHS lanes without an UPHY
    // controller-state request. The core clock is distinct from slot REFCLK.
    if !fw.clock_enabled(hw, C5_CLOCK)? {
        fw.enable_c5_clock(hw)?;
    }
    if !fw.clock_enabled(hw, C5_CLOCK)? {
        return Err(Error::Clock(0));
    }
    let mut rate = fw.rate(hw, C5_CLOCK)?;
    if rate != u64::from(CORE_HZ) {
        rate = fw.c5_clock_rate(hw, CORE_HZ)?;
        if rate == u64::from(CORE_HZ) {
            rate = fw.rate(hw, C5_CLOCK)?;
        }
    }
    if rate != u64::from(CORE_HZ) {
        return Err(Error::Clock(rate));
    }
    trace(b"PCIe C5 clock Hz", CORE_HZ);
    Ok(())
}

fn output(hw: &mut impl Io, pin: usize, high: bool) -> Result<(), Error> {
    const ENABLE_OUTPUT: u32 = (1 << 1) | 1;
    const FLOAT: u32 = 1;
    const VALUE: usize = 0x10;
    const CONTROL: usize = 0xc;

    let level = u32::from(high);
    modify(hw, pin + VALUE, 1, level);
    modify(hw, pin + CONTROL, FLOAT, 0);
    modify(hw, pin, 0, ENABLE_OUTPUT);
    hw.barrier();
    if hw.read(pin) & ENABLE_OUTPUT == ENABLE_OUTPUT
        && hw.read(pin + CONTROL) & FLOAT == 0
        && hw.read(pin + VALUE) & 1 == level
    {
        Ok(())
    } else {
        Err(Error::Gpio(pin))
    }
}

fn setup(hw: &mut impl Io) -> Result<(), Error> {
    // Assert slot PERST# and force CLKREQ# low. Restore REFCLK output after
    // the firmware's NVMe probe has shut it off.
    modify(hw, CTRL, LTSSM, 1 << 6);
    modify(hw, PIN, PERST_N | (1 << 3) | (1 << 4), 1 << 2);
    hw.write(APPL + 8, 0); // Keep APPL interrupt forwarding masked.
    hw.barrier();
    output(hw, REFCLK_SEL, false)?;
    output(hw, SLOT_3V3, true)?;
    output(hw, SLOT_12V, false)?;

    hw.write(APPL + 0x100, 4); // Root port device type.
    hw.write(APPL + 0x104, DBI as u32);
    hw.write(APPL + 0x108, ATU as u32);
    hw.write(APPL + 0x114, 0);
    modify(hw, APPL + 0x110, 15 << 10, 3 << 10);
    for lane in P2U {
        modify(hw, lane + 0x78, 1 << 3, 1 << 2);
        modify(hw, lane + 0xc0, 1, 2);
        modify(hw, lane + 0xc4, 0, 2);
        modify(hw, lane + 0xa4, 0xffff, 160);
    }
    hw.barrier();
    // The slot power-to-PERST# interval is at least 100 ms.
    hw.delay_us(100_000);
    Ok(())
}

fn pcie_cap(hw: &mut impl Io, base: usize) -> Result<usize, Error> {
    capability(hw, base, 0x10)
        .filter(|cap| cap - base <= 0xcc)
        .ok_or(Error::Config)
}

fn train(hw: &mut impl Host, trace: &mut impl FnMut(&[u8], u32)) -> Result<(usize, u32), Error> {
    let cap = pcie_cap(hw, DBI)?;
    if !command(hw, DBI, CONFIG_ONLY) {
        return Err(Error::Config);
    }

    // Match the firmware's working Gen1 x1 mode for this card.
    modify(hw, DBI + 0xb40, 0x3ff, 19);
    let link_control2 = hw.read(cap + 0x30) as u16;
    hw.write16(cap + 0x30, (link_control2 & !0xf) | 1);
    modify(
        hw,
        DBI + 0x710,
        (0x3f << 16) | (1 << 7),
        (1 << 16) | (1 << 5),
    );
    modify(hw, DBI + 0x80c, (0x1f << 8) | (1 << 17), 1 << 8);

    hw.write(DBI + 0x18, 0x0001_0100);
    hw.write16(DBI + 0x1c, 0x00f0); // Close bridge I/O forwarding.
    hw.write(DBI + 0x20, 0x0000_fff0); // Keep memory closed until BARs are assigned.
    hw.write(DBI + 0x24, 0x0000_fff0); // Close prefetchable forwarding.
    hw.barrier();

    modify(hw, CTRL, 0, LTSSM);
    hw.barrier();
    modify(hw, PIN, 0, PERST_N);
    hw.barrier();
    hw.delay_us(100_000);

    for _ in 0..1000 {
        let status = hw.read(cap + 0x10) >> 16;
        if hw.read(LINK) & 1 != 0 && status & DLL_ACTIVE != 0 {
            trace(b"PCIe C5 link status", status);
            if status & WIDTH_SPEED_MASK != GEN1_X1 {
                return Err(Error::LinkStatus(status));
            }
            return Ok((cap, status));
        }
        hw.delay_us(1000);
    }
    Err(Error::Link(hw.read(DEBUG)))
}

fn stop_link(hw: &mut impl Io) {
    modify(hw, PIN, PERST_N, 0);
    modify(hw, CTRL, LTSSM, 0);
    hw.barrier();
}

fn command(hw: &mut impl Host, device: usize, value: u16) -> bool {
    hw.write16(device + COMMAND, value);
    hw.barrier();
    hw.read(device + COMMAND) as u16 & 7 == value & 7
}

fn max_payload(hw: &mut impl Host, root: usize, endpoint: usize) -> Result<u32, Error> {
    let root_supported = hw.read(root + 4) & 7;
    let endpoint_supported = hw.read(endpoint + 4) & 7;
    if root_supported > 5 || endpoint_supported > 5 {
        return Err(Error::Config);
    }
    let payload = root_supported.min(endpoint_supported);
    for cap in [root, endpoint] {
        let ctrl = hw.read(cap + 8) as u16;
        hw.write16(cap + 8, (ctrl & !(7 << 5)) | ((payload as u16) << 5));
        hw.barrier();
        if (hw.read(cap + 8) >> 5) & 7 != payload {
            return Err(Error::Config);
        }
    }
    Ok(128 << payload)
}

fn probe_bar(hw: &mut impl Io, reg: usize, bytes: usize) -> Result<(), Error> {
    let old = hw.read(reg);
    if old & 0xf != 0 {
        return Err(Error::Bar(reg - CONFIG, old));
    }
    hw.write(reg, u32::MAX);
    hw.barrier();
    let mask = hw.read(reg);
    hw.write(reg, old);
    hw.barrier();
    if mask == 0u32.wrapping_sub(bytes as u32) {
        Ok(())
    } else {
        Err(Error::Bar(reg - CONFIG, mask))
    }
}

fn configure(
    hw: &mut impl Host,
    root_cap: usize,
    link_status: u32,
    trace: &mut impl FnMut(&[u8], u32),
) -> Result<Endpoint, Error> {
    window(hw, CFG_WINDOW, CONFIG, 0x20000, BDF, 4).map_err(|_| Error::Window)?;
    let mut id = hw.read(CONFIG);
    for _ in 0..100 {
        if id != 0xffff_0001 {
            break;
        }
        hw.delay_us(1000);
        id = hw.read(CONFIG);
    }
    trace(b"PCIe C5 01:00.0 id", id);
    if id != ID {
        return Err(Error::Endpoint(id));
    }
    let class = hw.read(CONFIG + 8);
    let subsystem = hw.read(CONFIG + 0x2c);
    trace(b"PCIe C5 01:00.0 class", class);
    trace(b"PCIe C5 01:00.0 subsystem", subsystem);
    if class != CLASS || subsystem != SUBSYSTEM || hw.read(CONFIG + 12) & 0x00ff_0000 != 0 {
        return Err(Error::Identity { class, subsystem });
    }
    if !command(hw, CONFIG, CONFIG_ONLY) {
        return Err(Error::Config);
    }
    // A reset endpoint must have both MSI modes disabled before we enable decoding.
    for (id, bit) in [(5, 16), (0x11, 31)] {
        if let Some(cap) = capability(hw, CONFIG, id)
            && hw.read(cap) & (1 << bit) != 0
        {
            return Err(Error::Config);
        }
    }
    let ep_cap = pcie_cap(hw, CONFIG)?;
    trace(
        b"PCIe C5 MaxPayload bytes",
        max_payload(hw, root_cap, ep_cap)?,
    );

    probe_bar(hw, EP_BAR0, BAR0_SIZE)?;
    probe_bar(hw, EP_BAR5, BAR5_SIZE)?;
    // The bridge forwards whole MiB units. A byte-granular limit at
    // the end of BAR5 did not read back on this controller. Match the
    // bridge window. CPU mappings remain one page per BAR.
    const WINDOW_BYTES: usize = (BAR5 - BAR0 + BAR5_SIZE).next_multiple_of(1 << 20);
    if window(hw, MEM_WINDOW, BAR0, WINDOW_BYTES, BUS_BAR0 as u32, 0).is_err() {
        for (off, label) in [
            (4, b"C5 iATU enable".as_slice()),
            (8, b"C5 iATU base"),
            (12, b"C5 iATU base high"),
            (16, b"C5 iATU limit"),
            (20, b"C5 iATU target"),
        ] {
            trace(label, hw.read(MEM_WINDOW + off));
        }
        return Err(Error::Window);
    }
    hw.write(EP_BAR0, BUS_BAR0 as u32);
    hw.write(EP_BAR5, BUS_BAR5 as u32);
    hw.barrier();
    if hw.read(EP_BAR0) != BUS_BAR0 as u32 || hw.read(EP_BAR5) != BUS_BAR5 as u32 {
        return Err(Error::Config);
    }
    hw.write(
        DBI + 0x20,
        (BUS_BAR0 as u32 >> 16) | (LAST_BAR_BYTE as u32 & 0xfff0_0000),
    );
    hw.barrier();
    if !command(hw, DBI, MEMORY_ONLY) || !command(hw, CONFIG, MEMORY_ONLY) {
        let _ = command(hw, CONFIG, CONFIG_ONLY);
        return Err(Error::Config);
    }

    Ok(Endpoint {
        id,
        subsystem,
        class,
        link_status,
    })
}

impl Endpoint {
    /// The caller must prepare DMA mappings and quiesce the card before
    /// handing control back. Only this method enables either bus master.
    pub fn master(&self, hw: &mut impl Host, enable: bool) -> Result<(), Error> {
        if hw.read(LINK) & 1 == 0 || hw.read(CONFIG) != ID || hw.read(CONFIG + 0x2c) != SUBSYSTEM {
            let _ = command(hw, DBI, MEMORY_ONLY);
            return Err(Error::Config);
        }

        if enable {
            if command(hw, DBI, DMA_ENABLED) && command(hw, CONFIG, DMA_ENABLED) {
                return Ok(());
            }
            let _ = command(hw, CONFIG, MEMORY_ONLY);
            let _ = command(hw, DBI, MEMORY_ONLY);
        } else {
            let endpoint = command(hw, CONFIG, MEMORY_ONLY);
            let bridge = command(hw, DBI, MEMORY_ONLY);
            if endpoint && bridge {
                return Ok(());
            }
        }
        Err(Error::Config)
    }
}

#[cfg(test)]
#[path = "c5/tests.rs"]
mod tests;
