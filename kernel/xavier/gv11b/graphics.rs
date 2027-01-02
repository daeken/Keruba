//! First, independent GR session on the Xavier. Owned only by the initial
//! hardware inventory on CPU 0, with CE2 idle and the domain still powered.
//! Related R32.6.1 nvgpu paths: gk20a/gr_gk20a.c:gk20a_init_gr_prepare,
//! common/mc/mc_gm20b.c:gm20b_mc_reset, gp106/pmu_gp106.c:gp106_pmu_engine_reset.
use super::super::storage_map::gpu;
use super::{BASE, Event, Io, acr, firmware, gr_topology, netlist, reservation, top};
use super::{gr_boot, gr_device, gr_platform, gr_tables};
use core::sync::atomic::{AtomicBool, Ordering};

const GR: u32 = 1 << 12;
const GRAPHICS: u32 = GR | (1 << 27) | (1 << 28); // PGRAPH, BLG, PERFMON
const ENGINE: usize = BASE + 0x10a3c0;
const PMU: usize = BASE + 0x10a000;
const FECS: usize = BASE + 0x409000;
const GPCCS: usize = BASE + 0x41a000;

static mut WORK: acr::Workspace = acr::Workspace::ZERO;
static CLAIMED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Owned,
    Enable,
    Reset,
    Scrub(usize, u32),
    Capacity,
    Topology(gr_topology::Error),
    Netlist,
    Reservation,
    Stage(acr::Error),
    Management(super::pmu::Error),
    Controllers(gr_boot::Error),
    Device(gr_device::Error),
    Platform(gr_platform::Error),
    Interrupt(u32),
    Restore,
}

macro_rules! fw {
    ($file:literal) => {
        include_bytes!(concat!(env!("KERUBA_GV11B_FIRMWARE"), "/", $file))
    };
}

fn set(hw: &mut impl Io, pa: usize, value: u32) -> u32 {
    hw.write(pa, value);
    hw.barrier();
    let actual = hw.read(pa);
    hw.delay_us(20);
    actual
}

fn capacity(hw: &mut impl Io, base: usize) -> Result<u32, Error> {
    for _ in 0..10_000 {
        let ctrl = hw.read(base + 0x10c);
        if ctrl & 6 == 0 {
            let cfg = hw.read(base + 0x108);
            if cfg == u32::MAX || cfg & 511 == 0 || (cfg >> 9) & 511 == 0 {
                return Err(Error::Capacity);
            }
            return Ok(cfg);
        }
        hw.delay_us(5)
    }
    Err(Error::Scrub(base - BASE, hw.read(base + 0x10c)))
}

// CBoot identifies this production T194 developer kit as A02P. The
// GPU revision byte (0xa1 on this kit) is not the Tegra chip revision.
const STEPPING: gr_device::Stepping = gr_device::Stepping::Later;

struct Programmer<'a, I> {
    hw: &'a mut I,
    budget: u32,
}

impl<I: Io> gr_device::RegisterIo for Programmer<'_, I> {
    fn read(&mut self, offset: u32) -> Option<u32> {
        let pa = BASE + offset as usize;
        if offset & 3 != 0 || !gpu::PAGES.contains(&(pa & !4095)) {
            return None;
        }
        Some(self.hw.read(pa))
    }
    fn write(&mut self, offset: u32, value: u32) -> bool {
        let pa = BASE + offset as usize;
        if offset & 3 != 0 || !gpu::PAGES.contains(&(pa & !4095)) || gpu::read_only(pa & !4095) {
            return false;
        }
        self.hw.write(pa, value);
        self.hw.barrier();
        true
    }
    fn wait_idle(&mut self, condition: gr_tables::Idle, max_us: u32) -> bool {
        gr_boot::wait(self.hw, condition, max_us, &mut self.budget)
    }
}

fn state(hw: &mut impl Io) -> [u32; 4] {
    [0x400100, 0x400108, 0x400700, 0x40060c].map(|offset| hw.read(BASE + offset))
}

fn configure(
    hw: &mut impl Io,
    net: &netlist::Netlist<'_>,
    topology: &gr_topology::Topology,
    report: &mut impl FnMut(Event),
) -> Result<(), Error> {
    let mut io = Programmer {
        hw,
        budget: 1_000_000,
    };
    let ecc = gr_platform::preflight_ecc(&mut io).map_err(Error::Platform)?;
    let mask = [
        ecc.lrf,
        ecc.l1_data,
        ecc.l1_tag,
        ecc.cbu,
        ecc.icache,
        ecc.ltc,
    ]
    .into_iter()
    .enumerate()
    .fold(0u32, |v, (i, bit)| v | ((bit as u32) << i));
    report(Event::Graphics(
        "ECC units/PCE mask/FB MMU/GR intr",
        [
            mask,
            io.hw.read(BASE + 0x104028),
            io.hw.read(BASE + 0x100c80),
            io.hw.read(BASE + 0x400100),
        ],
    ));
    gr_device::prepare(&mut io, topology).map_err(Error::Device)?;
    gr_platform::priv_timeout(&mut io).map_err(Error::Platform)?;
    gr_platform::polled_reporting(&mut io).map_err(Error::Platform)?;
    gr_platform::scrub_ecc(&mut io, topology, ecc, |io, us| {
        if us > io.budget {
            return false;
        }
        io.budget -= us;
        io.hw.delay_us(us);
        true
    })
    .map_err(Error::Platform)?;
    gr_device::enable_exceptions(&mut io).map_err(Error::Device)?;
    report(Event::Graphics(
        "device prepared intr/exception/status/engine",
        state(io.hw),
    ));
    gr_device::load_device(&mut io, topology, STEPPING, net).map_err(Error::Device)?;
    let intr = io.hw.read(BASE + 0x400100);
    if intr != 0 {
        return Err(Error::Interrupt(intr));
    }
    Ok(())
}

fn inspect(hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<(), Error> {
    let cfg = capacity(hw, PMU)?;
    let fecs = capacity(hw, FECS)?;
    let gpccs = capacity(hw, GPCCS)?;
    report(Event::Graphics(
        "HWCFG PMU/FECS/GPCCS",
        [cfg, fecs, gpccs, 0],
    ));
    let fs = hw.read(BASE + gr_topology::FS_GPC as usize);
    let [p0, p1] = gr_topology::PES_TPC_MASK.map(|addr| hw.read(BASE + addr as usize));
    let ltcs = hw.read(BASE + 0x100800) & 31;
    report(Event::Graphics("GPC/PES0/PES1/LTC", [fs, p0, p1, ltcs]));
    let topology =
        gr_topology::Topology::from_registers(fs, [p0, p1], ltcs).map_err(Error::Topology)?;
    if topology.raster_tiles().len() != 4 {
        return Err(Error::Capacity);
    }
    let mut counts = [0; 2];
    topology.zcull_registers(|_, _| counts[0] += 1);
    topology.floorsweep_registers(|_, _| counts[1] += 1);
    report(Event::Graphics(
        "TPC/SM masks and ZCULL/FS writes",
        [
            topology.tpc_mask().into(),
            topology.sm_mask().into(),
            counts[0],
            counts[1],
        ],
    ));
    let net = netlist::Netlist::parse(fw!("NETD_img.bin")).map_err(|_| Error::Netlist)?;
    let package = firmware::Package {
        net: net.firmware(),
        fecs: fw!("fecs.bin"),
        gpccs: fw!("gpccs.bin"),
        desc: fw!("gpmu_ucode_desc.bin"),
        image: fw!("gpmu_ucode_image.bin"),
        signatures: [
            fw!("gpccs_sig.bin"),
            fw!("fecs_sig.bin"),
            fw!("pmu_sig.bin"),
        ],
    };
    let bounds = reservation::measure(hw).ok_or(Error::Reservation)?;
    let work = &raw mut WORK;
    // SAFETY: run is one-shot, no DMA reference to WORK is published
    // before prepare returns, and the returned descriptor borrows only BL.
    let input = unsafe {
        (*work).prepare(
            work.addr() as u64,
            bounds,
            cfg,
            package,
            fw!("acr_ucode.bin"),
            fw!("pmu_bl.bin"),
        )
    }
    .map_err(Error::Stage)?;
    report(Event::Graphics(
        "GPCCS/FECS/PMU offsets and bytes",
        [
            input.layout.images[0],
            input.layout.images[1],
            input.layout.images[2],
            input.layout.bytes,
        ],
    ));
    report(Event::Graphics(
        "staged instance/BL bytes/ACR VA/argv",
        [
            input.inst,
            input.bl.len() as u32,
            input.args[9],
            input.layout.argv,
        ],
    ));
    let queues = super::pmu::initialize(hw, &input, |name, values| {
        report(Event::Graphics(name, values))
    })
    .map_err(Error::Management)?;
    super::gr_boot::start(hw, &net, queues, input.graphics_inst, |name, values| {
        report(Event::Graphics(name, values))
    })
    .map_err(Error::Controllers)?;
    let ready = configure(hw, &net, &topology, report);
    report(Event::Graphics(
        "device tables intr/exception/status/engine",
        state(hw),
    ));
    ready?;
    Ok(())
}

pub fn run(hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<(), Error> {
    if CLAIMED.swap(true, Ordering::AcqRel) {
        return Err(Error::Owned);
    }
    let before = hw.read(top::ENABLE);
    let engine = hw.read(ENGINE);
    report(Event::Graphics(
        "start MC/PMU engine",
        [before, engine, 0, 0],
    ));
    if before & GRAPHICS != 0 || engine > 1 {
        return Err(Error::Owned);
    }
    let first = (|| {
        if set(hw, ENGINE, 1) != 1 || set(hw, ENGINE, 0) != 0 {
            return Err(Error::Reset);
        }
        let enabled = set(hw, top::ENABLE, before | GRAPHICS);
        report(Event::Graphics(
            "enabled MC/PMU engine",
            [enabled, hw.read(ENGINE), 0, 0],
        ));
        if enabled & GR == 0 {
            return Err(Error::Enable);
        }
        inspect(hw, report)
    })();
    let reset = set(hw, ENGINE, 1);
    let after = set(hw, top::ENABLE, before);
    let restored = set(hw, ENGINE, engine);
    report(Event::Graphics(
        "restored MC/PMU engine",
        [after, restored, 0, 0],
    ));
    if reset != 1 || after != before || restored != engine {
        return Err(Error::Restore);
    }
    first
}
