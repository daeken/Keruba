//! CPU0 owns GR from power-up through final release. Boot uses a single
//! test surface. The render path retains independent contexts for Mesa's
//! uploads and rendering and schedules one hardware runlist at a time.
//! Related R32.6.1 nvgpu paths: gk20a/gr_gk20a.c:gk20a_init_gr_prepare,
//! common/mc/mc_gm20b.c:gm20b_mc_reset, gp106/pmu_gp106.c:gp106_pmu_engine_reset.
use super::super::storage_map::gpu;
pub use super::gr_exec::{Events, SubmitOptions};
use super::{BASE, Event, Io, acr, firmware, gr_topology, netlist, reservation, top};
use super::{gr_boot, gr_device, gr_image, gr_methods, gr_platform, gr_tables, hub};
use super::{gr_exec, render_vm::RenderVm};
use core::sync::atomic::{AtomicBool, Ordering};
#[cfg(all(keruba_xavier, keruba_runtime, not(test)))]
use core::{ops::Range, sync::atomic::AtomicPtr};

const GR: u32 = 1 << 12;
const GR_COPY: u32 = (1 << 6) | (1 << 7); // LCE0 and LCE1 share runlist 0.
const GRAPHICS: u32 = GR | GR_COPY | (1 << 27) | (1 << 28); // PGRAPH, BLG, PERFMON
const ENGINE: usize = BASE + 0x10a3c0;
const PMU: usize = BASE + 0x10a000;
const FECS: usize = BASE + 0x409000;
const GPCCS: usize = BASE + 0x41a000;

pub const PAIRS: usize = super::arena::GR_STREAMS / 2;
type Storage = [[gr_image::Storage; 2]; PAIRS];
const EMPTY_STORAGE: Storage = [const { [const { gr_image::Storage::ZERO }; 2] }; PAIRS];
#[cfg(not(all(keruba_xavier, keruba_runtime, not(test))))]
static mut STORAGE: Storage = EMPTY_STORAGE;
#[cfg(all(keruba_xavier, keruba_runtime, not(test)))]
static STORAGE: AtomicPtr<Storage> = AtomicPtr::new(core::ptr::null_mut());
#[cfg(all(keruba_xavier, keruba_runtime, not(test)))]
pub const STORAGE_BYTES: usize = size_of_val(&EMPTY_STORAGE);
// Never mapped in a GPU VM. Keep the pristine FECS save even when slot zero is reused.
static mut TEMPLATE: [u8; gr_image::CAPACITY] = [0; gr_image::CAPACITY];

/// # Safety
/// CPU 0 calls this once before any GR use. The complete range is exclusive,
/// permanently withheld from the frame bank, and identity-mapped coherent RAM.
#[cfg(all(keruba_xavier, keruba_runtime, not(test)))]
pub unsafe fn init_storage(region: Range<usize>) {
    assert!(region.start >= 0x8000_0000 && region.start.is_multiple_of(align_of::<Storage>()));
    assert!(region.end <= 1 << 32 && region.len() >= STORAGE_BYTES);
    assert!(STORAGE.load(Ordering::Relaxed).is_null());
    let base = region.start as *mut Storage;
    // SAFETY: no views exist yet, and the storage consists of integer arrays
    // and page tables whose valid initial representation is all zeroes.
    unsafe { base.cast::<u8>().write_bytes(0, region.len()) };
    STORAGE.store(base, Ordering::Release);
}

fn storage(slot: usize, channel: usize) -> *mut gr_image::Storage {
    assert!(slot < PAIRS && channel < 2);
    #[cfg(all(keruba_xavier, keruba_runtime, not(test)))]
    let base = {
        let base = STORAGE.load(Ordering::Acquire);
        assert!(!base.is_null());
        base
    };
    #[cfg(not(all(keruba_xavier, keruba_runtime, not(test))))]
    let base = &raw mut STORAGE;
    // SAFETY: the array is pinned for the whole boot. The renderer manages
    // exclusive access to each slot and its lifetime across DMA.
    unsafe { &raw mut (*base)[slot][channel] }
}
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
    Draw(super::gr_draw::Error),
    Execute(gr_exec::Error),
    Interrupt(u32),
    Image(gr_image::Error),
    Method(gr_methods::Error),
    Coherence(hub::Error),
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

fn golden(
    hw: &mut impl Io,
    net: &netlist::Netlist<'_>,
    topology: &gr_topology::Topology,
    bytes: u32,
    slot: usize,
    vm: Option<&mut RenderVm<'_>>,
    report: &mut impl FnMut(Event),
) -> Result<gr_image::Prepared, Error> {
    let storage = storage(slot, 0);
    // SAFETY: CPU0 owns this pinned allocation. No controller has been
    // given this PDB or RAMIN. prepare returns a value with no references.
    let dma = storage.addr() as u64;
    let pce = hw.read(BASE + 0x104028);
    let p = unsafe {
        match vm {
            Some(vm) => (*storage).prepare_render(dma, bytes as usize, topology, pce, 2 * slot, vm),
            None => (*storage).prepare(dma, bytes as usize, topology, pce),
        }
    }
    .map_err(Error::Image)?;
    let root = u32::try_from(p.layout.root_dma).map_err(|_| Error::Image(gr_image::Error::Dma))?;
    report(Event::Graphics(
        "channel PDB/instance/runlist/VEID header",
        [
            root,
            p.instance(),
            p.runlist,
            p.layout.context.veid_header_va as u32,
        ],
    ));
    hw.barrier();
    hub::graphics_root(hw, root).map_err(Error::Coherence)?;
    gr_boot::reset_context(hw).map_err(Error::Controllers)?;
    gr_methods::Fecs::new(&mut gr_boot::Registers(hw), 500_000)
        .bind_channel(p.ramin.into())
        .map_err(Error::Method)?;
    report(Event::Graphics(
        "FECS bound current/new/mailbox/intr",
        [
            hw.read(FECS + 0xb00),
            hw.read(FECS + 0xb04),
            hw.read(FECS + 0x800),
            hw.read(BASE + 0x400100),
        ],
    ));
    let mut io = Programmer {
        hw,
        budget: 1_000_000,
    };
    gr_device::load_golden(
        &mut io,
        topology,
        STEPPING,
        net,
        &p.buffers,
        gr_platform::disable_gr_blcg,
    )
    .map_err(Error::Device)?;
    let status = state(hw);
    report(Event::Graphics(
        "golden tables intr/exception/status/engine",
        status,
    ));
    if status[0] != 0 {
        return Err(Error::Interrupt(status[0]));
    }
    hub::synchronize_graphics(hw).map_err(Error::Coherence)?;
    // SAFETY: No FIFO channel is scheduled on this VM. FECS has completed
    // the bind and all engine activity is idle and synchronized with RAM.
    unsafe { (*storage).seed(&p) }.map_err(Error::Image)?;
    hw.barrier();
    gr_methods::Fecs::new(&mut gr_boot::Registers(hw), 500_000)
        .save_golden(p.ramin.into())
        .map_err(Error::Method)?;
    hub::synchronize_graphics(hw).map_err(Error::Coherence)?;
    // SAFETY: the save method acknowledged completion. L2 has written
    // back and invalidated the image. No runlist points at these pages.
    unsafe {
        report(Event::Graphics(
            "golden magic/GPC/bytes/nonzero words",
            (*storage).inventory(&p),
        ));
        (*storage).install(&p).map_err(Error::Image)?;
    }
    hw.barrier();
    gr_boot::release_context(hw);
    hub::graphics_root(hw, root).map_err(Error::Coherence)?;
    Ok(p)
}

fn inspect(
    hw: &mut impl Io,
    slot: usize,
    vm: Option<&mut RenderVm<'_>>,
    report: &mut impl FnMut(Event),
) -> Result<(gr_image::Prepared, gr_topology::Topology), Error> {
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
    // SAFETY: the previous power cycle has ended. No DMA reference to WORK is published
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
    let sizes = gr_boot::start(hw, &net, queues, input.graphics_inst, |name, values| {
        report(Event::Graphics(name, values))
    })
    .map_err(Error::Controllers)?;
    let ready = configure(hw, &net, &topology, report);
    report(Event::Graphics(
        "device tables intr/exception/status/engine",
        state(hw),
    ));
    ready?;
    let saved = golden(hw, &net, &topology, sizes.golden_bytes, slot, vm, report);
    report(Event::Graphics(
        "context intr/exception/status/engine",
        state(hw),
    ));
    if saved.is_err() {
        report(Event::Graphics(
            "context current/mailbox/FB intr/fault",
            [
                hw.read(FECS + 0xb00),
                hw.read(FECS + 0x800),
                hw.read(BASE + 0x100a20),
                hw.read(BASE + 0x100e60),
            ],
        ));
    }
    Ok((saved?, topology))
}

struct Reset {
    before: u32,
    engine: u32,
}

fn enable(hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<Reset, Error> {
    if CLAIMED.swap(true, Ordering::AcqRel) {
        return Err(Error::Owned);
    }
    let before = hw.read(top::ENABLE);
    let engine = hw.read(ENGINE);
    report(Event::Graphics(
        "start MC/PMU engine",
        [before, engine, 0, 0],
    ));
    if before & GRAPHICS != 0 || engine > 1 || !top::graphics_group(hw) {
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
        if enabled & (GR | GR_COPY) != GR | GR_COPY {
            return Err(Error::Enable);
        }
        Ok(())
    })();
    let reset = Reset { before, engine };
    if let Err(error) = first {
        reset.restore(hw, report)?;
        return Err(error);
    }
    Ok(reset)
}

impl Reset {
    fn restore(self, hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<(), Error> {
        let Reset { before, engine } = self;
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
        CLAIMED.store(false, Ordering::Release);
        Ok(())
    }
}

pub fn run(hw: &mut impl Io, seed: u32, report: &mut impl FnMut(Event)) -> Result<(), Error> {
    let reset = enable(hw, report)?;
    let result = inspect(hw, 0, None, report).and_then(|(prepared, _)| {
        // SAFETY: CPU0 is the sole owner and all context transfers retired.
        unsafe {
            super::gr_draw::draw(hw, storage(0, 0), &prepared, seed, |name, values| {
                report(Event::Graphics(name, values))
            })
        }
        .map_err(Error::Draw)
    });
    reset.restore(hw, report)?;
    result
}

/// One physical GR runlist. Each logical channel has a dedicated RAMIN,
/// FECS image, BAR2 method buffer, USERD, report and VM root.
#[must_use = "close GR before releasing its backing or power domain"]
pub struct Renderer {
    reset: Reset,
    topology: gr_topology::Topology,
    bytes: usize,
    pce: u32,
    clients: [Option<Pair>; PAIRS],
    current: Option<(usize, usize)>,
}

struct Pair {
    schedules: [(u32, u32); 2],
    streams: [gr_exec::Stream; 2],
    roots: [u32; 2],
}

impl Pair {
    fn new(
        hw: &mut impl Io,
        a: gr_image::Prepared,
        b: gr_image::Prepared,
        seed: u32,
        report: &mut impl FnMut(Event),
    ) -> Result<Self, Error> {
        let roots = [a.layout.root_dma, b.layout.root_dma];
        if roots[0] == roots[1] || roots.iter().any(|&root| root > u32::MAX as u64) {
            return Err(Error::Image(gr_image::Error::Dma));
        }
        let roots = roots.map(|root| root as u32);
        hw.barrier();
        for root in roots {
            hub::graphics_root(hw, root).map_err(Error::Coherence)?;
        }
        report(Event::Graphics(
            "render roots and instances",
            [roots[0], roots[1], a.instance(), b.instance()],
        ));
        Ok(Self {
            schedules: [(super::gr_channel::DEFAULT_SLICE_US, 0); 2],
            streams: [
                gr_exec::Stream::new(&a, seed).map_err(Error::Execute)?,
                gr_exec::Stream::new(&b, seed ^ 0x8000_0000).map_err(Error::Execute)?,
            ],
            roots,
        })
    }
}

// Called under the GR device lease while the selected pair is unpublished.
unsafe fn channel(
    slot: usize,
    idx: usize,
    bytes: usize,
    topology: &gr_topology::Topology,
    pce: u32,
    vm: &mut RenderVm<'_>,
) -> Result<gr_image::Prepared, Error> {
    let dst = storage(slot, idx);
    unsafe {
        let p = (*dst)
            .prepare_render(dst.addr() as u64, bytes, topology, pce, 2 * slot + idx, vm)
            .map_err(Error::Image)?;
        core::ptr::copy_nonoverlapping(
            (&raw const TEMPLATE).cast::<u8>(),
            (&raw mut (*dst).memory.golden).cast::<u8>(),
            bytes,
        );
        (*dst).install(&p).map_err(Error::Image)?;
        Ok(p)
    }
}

impl Renderer {
    /// # Safety
    /// CPU0 owns both engines and the pinned root pairs. The selected VMs
    /// have vacant upper halves. Keep all DMA pages until clean retirement
    /// or confirmed power-off, including any failure during attachment.
    pub unsafe fn open(
        hw: &mut impl Io,
        slot: usize,
        vms: &mut [RenderVm<'_>; 2],
        seed: u32,
        report: &mut impl FnMut(Event),
    ) -> Result<Self, Error> {
        if slot >= PAIRS {
            return Err(Error::Owned);
        }
        let reset = enable(hw, report)?;
        let start = (|| {
            let [first, second] = vms;
            let (a, topology) = inspect(hw, slot, Some(first), report)?;
            let bytes = a.layout.context.image_bytes;
            // The first FECS save completed and no client has executed.
            let pce = hw.read(BASE + 0x104028);
            let b = unsafe {
                core::ptr::copy_nonoverlapping(
                    (&raw const (*storage(slot, 0)).memory.golden).cast::<u8>(),
                    (&raw mut TEMPLATE).cast::<u8>(),
                    bytes,
                );
                channel(slot, 1, bytes, &topology, pce, second)?
            };
            Ok((Pair::new(hw, a, b, seed, report)?, topology, bytes, pce))
        })();
        let (pair, topology, bytes, pce) = match start {
            Ok(value) => value,
            Err(e) => {
                reset.restore(hw, report)?;
                return Err(e);
            }
        };
        let mut clients = [const { None }; PAIRS];
        clients[slot] = Some(pair);
        Ok(Self {
            reset,
            topology,
            bytes,
            pce,
            clients,
            current: None,
        })
    }

    /// # Safety
    /// Same DMA backing contract as open. VMs must belong to the vacant slot.
    pub unsafe fn attach(
        &mut self,
        hw: &mut impl Io,
        slot: usize,
        vms: &mut [RenderVm<'_>; 2],
        seed: u32,
        report: &mut impl FnMut(Event),
    ) -> Result<(), Error> {
        if slot >= PAIRS || self.clients[slot].is_some() || self.current.is_some() {
            return Err(Error::Owned);
        }
        let [a, b] = vms;
        let (a, b) = unsafe {
            (
                channel(slot, 0, self.bytes, &self.topology, self.pce, a)?,
                channel(slot, 1, self.bytes, &self.topology, self.pce, b)?,
            )
        };
        self.clients[slot] = Some(Pair::new(hw, a, b, seed, report)?);
        Ok(())
    }

    pub fn pause(&mut self, hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<(), Error> {
        if let Some((slot, idx)) = self.current {
            self.clients[slot].as_mut().ok_or(Error::Owned)?.streams[idx]
                .stop(hw, |k, v| report(Event::Graphics(k, v)))
                .map_err(Error::Execute)?;
            self.current = None;
        }
        Ok(())
    }

    pub fn main_bytes(&self) -> usize {
        self.bytes
    }

    /// Access the saved FECS image only while both runlists are withdrawn.
    /// A sibling has identical context VAs. Its own RAMIN, VEID header,
    /// queue and report remain lane-local. The platform also carries the
    /// TSG's method contents between its fixed BAR2 pages.
    ///
    /// # Safety
    /// The caller retains the device lease, has completed a successful
    /// pause, and serializes all DMA and all CPU access to this pair.
    pub unsafe fn saved_main(&mut self, slot: usize, idx: usize) -> Result<&mut [u8], Error> {
        if self.current.is_some() || idx >= 2 || self.clients.get(slot).is_none_or(Option::is_none)
        {
            return Err(Error::Owned);
        }
        let image = unsafe { &mut *storage(slot, idx) };
        image.memory.main.get_mut(..self.bytes).ok_or(Error::Owned)
    }

    /// # Safety
    /// As for saved_main. The source must be the image saved from the
    /// same live hardware address space and scheduling group.
    pub unsafe fn restore_main(
        &mut self,
        hw: &mut impl Io,
        slot: usize,
        idx: usize,
        source: &[u8],
    ) -> Result<(), Error> {
        if source.len() != self.bytes {
            return Err(Error::Owned);
        }
        unsafe { self.saved_main(slot, idx)? }.copy_from_slice(source);
        // schedule() may skip a redundant compute-mode write. Keep its
        // per-lane cache in sync before applying the group's latest mode.
        let compute = self.clients[slot].as_ref().ok_or(Error::Owned)?.schedules[idx].1;
        unsafe { &mut *storage(slot, idx) }
            .set_compute(compute)
            .map_err(Error::Image)?;
        hw.barrier();
        Ok(())
    }

    pub fn remap(
        &self,
        hw: &mut impl Io,
        slot: usize,
        vms: &mut [RenderVm<'_>; 2],
    ) -> Result<(), Error> {
        let pair = self
            .clients
            .get(slot)
            .and_then(Option::as_ref)
            .ok_or(Error::Owned)?;
        if self.current.is_some() {
            return Err(Error::Owned);
        }
        for (i, vm) in vms.iter_mut().enumerate() {
            if vm.root_dma() != u64::from(pair.roots[i]) {
                return Err(Error::Image(gr_image::Error::Dma));
            }
            super::gr_vm::FirstGr::<{ gr_image::CAPACITY }>::map_render(
                storage(slot, i).addr() as u64,
                self.bytes,
                vm,
            )
            .map_err(|e| Error::Image(gr_image::Error::Mapping(e)))?;
        }
        hw.barrier();
        for root in pair.roots {
            hub::graphics_root(hw, root).map_err(Error::Coherence)?;
        }
        Ok(())
    }

    /// # Safety
    /// The runlist is withdrawn and synchronized. The caller has rebuilt
    /// only this lane's user bindings, and zeroed its BAR2 method page.
    /// Keep the same pinned root and backings through failure or retirement.
    pub unsafe fn reset_lane(
        &mut self,
        hw: &mut impl Io,
        slot: usize,
        idx: usize,
        vm: &mut RenderVm<'_>,
        seed: u32,
    ) -> Result<(), Error> {
        let pair = self
            .clients
            .get_mut(slot)
            .and_then(Option::as_mut)
            .ok_or(Error::Owned)?;
        if self.current.is_some() || idx >= 2 || u64::from(pair.roots[idx]) != vm.root_dma() {
            return Err(Error::Owned);
        }
        // Rebuild all private GPU pages from the pristine template. The
        // peer's saved context, RAMIN and queue indices remain untouched.
        let saved = unsafe { channel(slot, idx, self.bytes, &self.topology, self.pce, vm)? };
        let stream = gr_exec::Stream::new(&saved, seed).map_err(Error::Execute)?;
        hw.barrier();
        hub::graphics_root(hw, pair.roots[idx]).map_err(Error::Coherence)?;
        pair.schedules[idx] = (super::gr_channel::DEFAULT_SLICE_US, 0);
        pair.streams[idx] = stream;
        Ok(())
    }

    /// The caller has paused the runlist and cleared this pair's root pages.
    pub fn detach(&mut self, hw: &mut impl Io, slot: usize) -> Result<(), Error> {
        if self.current.is_some() {
            return Err(Error::Owned);
        }
        let pair = self
            .clients
            .get(slot)
            .and_then(Option::as_ref)
            .ok_or(Error::Owned)?;
        hw.barrier();
        for root in pair.roots {
            hub::graphics_root(hw, root).map_err(Error::Coherence)?;
        }
        self.clients[slot] = None;
        Ok(())
    }

    /// # Safety
    /// Keep the pinned pair and VM alive and serialize with all display,
    /// render and copy submissions. CE2 client runlists are always
    /// withdrawn between calls. A changed live GR lane is preempted first.
    pub unsafe fn schedule(
        &mut self,
        hw: &mut impl Io,
        slot: usize,
        idx: usize,
        us: u32,
        compute: u32,
        report: &mut impl FnMut(Event),
    ) -> Result<(), Error> {
        let pair = self
            .clients
            .get(slot)
            .and_then(Option::as_ref)
            .ok_or(Error::Owned)?;
        let old = *pair.schedules.get(idx).ok_or(Error::Owned)?;
        if old == (us, compute) {
            return Ok(());
        }
        self.pause(hw, report)?;
        let pair = self.clients[slot].as_mut().ok_or(Error::Owned)?;
        // SAFETY: Both engines have withdrawn from the lane. The stop
        // includes the GR writeback and cache synchronization before we
        // touch any of the saved state. CE2 retains the default control.
        let image = unsafe { &mut *storage(slot, idx) };
        if old.0 != us {
            image.set_timeslice(us).map_err(Error::Image)?;
        }
        if old.1 != compute {
            image.set_compute(compute).map_err(Error::Image)?;
            report(Event::Graphics(
                "compute preemption pair/lane/old/new",
                [slot as u32, idx as u32, old.1, compute],
            ));
        }
        hw.barrier();
        pair.schedules[idx] = (us, compute);
        Ok(())
    }

    /// # Safety
    /// Entries and mappings belong to the selected trusted client. All BOs
    /// and queue pages remain pinned throughout publication and retirement.
    pub unsafe fn execute(
        &mut self,
        hw: &mut impl Io,
        slot: usize,
        idx: usize,
        entries: &[[u32; 2]],
        options: SubmitOptions,
        report: &mut impl FnMut(Event),
    ) -> Result<u32, Error> {
        if idx >= 2 || self.clients.get(slot).is_none_or(Option::is_none) {
            return Err(Error::Owned);
        }
        if self.current != Some((slot, idx)) {
            self.pause(hw, report)?;
            let pair = self.clients[slot].as_mut().ok_or(Error::Owned)?;
            hw.barrier();
            hub::graphics_root(hw, pair.roots[idx]).map_err(Error::Coherence)?;
            self.current = Some((slot, idx));
            unsafe { pair.streams[idx].bind(hw, |k, v| report(Event::Graphics(k, v))) }
                .map_err(Error::Execute)?;
        }
        let pair = self.clients[slot].as_mut().ok_or(Error::Owned)?;
        unsafe {
            pair.streams[idx].issue(hw, storage(slot, idx), entries, options, |k, v| {
                report(Event::Graphics(k, v))
            })
        }
        .map_err(Error::Execute)
    }

    /// Consume the notification bits latched by synchronized submissions
    /// on this exact slot. The caller dispatches them before reusing it.
    pub fn take_events(&mut self, slot: usize, idx: usize) -> Events {
        self.clients[slot].as_mut().expect("completed lane").streams[idx].take_events()
    }

    /// # Safety
    /// Same pins, exclusive device lease and trusted-client contract as
    /// execute(). The session also owns the serial console-blit queue.
    pub unsafe fn execute_copy(
        &mut self,
        hw: &mut impl Io,
        session: &mut super::Session,
        slot: usize,
        idx: usize,
        entries: &[[u32; 2]],
        options: SubmitOptions,
        report: &mut impl FnMut(Event),
    ) -> Result<u32, Error> {
        if idx >= 2 || self.clients.get(slot).is_none_or(Option::is_none) {
            return Err(Error::Owned);
        }
        self.pause(hw, report)?;
        let pair = self.clients[slot].as_mut().ok_or(Error::Owned)?;
        hw.barrier();
        hub::graphics_root(hw, pair.roots[idx]).map_err(Error::Coherence)?;
        // SAFETY: the two render runlists are quiescent. The CE2 lender
        // keeps both owners' coherent allocations pinned through close.
        unsafe {
            pair.streams[idx].issue_copy(
                hw,
                session,
                storage(slot, idx),
                entries,
                options,
                |k, v| report(Event::Graphics(k, v)),
            )
        }
        .map_err(Error::Execute)
    }

    pub fn close(mut self, hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<(), Error> {
        let stopped = self.pause(hw, report);
        self.reset.restore(hw, report)?;
        stopped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaved_clients_switch_roots_and_retiring_one_preserves_the_other() {
        let topology = gr_topology::Topology::from_registers(0x40004, [5, 10], 2).unwrap();
        let mut hw = gr_exec::tests::Mock::new(storage(0, 0));
        hw.regs.insert(0x100c80, 0x18000);
        let mut log = |_| ();
        let mut roots = [[0; 2]; PAIRS];
        let clients = core::array::from_fn(|slot| {
            let [a, b] = core::array::from_fn(|idx| {
                // Synthetic physical addresses. No device consumes these pages.
                let dma = 0x9000_0000 + ((slot * 2 + idx) as u64) * 0x0100_0000;
                let p =
                    unsafe { (*storage(slot, idx)).prepare(dma, 0x37d00, &topology, 1) }.unwrap();
                roots[slot][idx] = p.layout.root_dma as u32;
                p
            });
            Some(Pair::new(&mut hw, a, b, 11 + slot as u32 * 6, &mut log).unwrap())
        });
        let mut renderer = Renderer {
            reset: Reset {
                before: 0,
                engine: 0,
            },
            topology,
            bytes: 0x37d00,
            pce: 1,
            clients,
            current: None,
        };
        let mut issue = |r: &mut Renderer, h: &mut gr_exec::tests::Mock, slot, idx| {
            h.storage = storage(slot, idx);
            let token = unsafe { r.execute(h, slot, idx, &[], SubmitOptions::default(), &mut log) }
                .unwrap();
            assert_eq!(h.regs[&0x100cb8], (roots[slot][idx] >> 8) | 2);
            token
        };
        assert_eq!(issue(&mut renderer, &mut hw, 0, 0), 11);
        assert_eq!(issue(&mut renderer, &mut hw, 1, 0), 17);
        assert_eq!(issue(&mut renderer, &mut hw, 0, 1), 0x8000_000b);
        assert_eq!(issue(&mut renderer, &mut hw, 1, 1), 0x8000_0011);
        for slot in 2..PAIRS {
            let seed = 11 + slot as u32 * 6;
            assert_eq!(issue(&mut renderer, &mut hw, slot, 1), seed ^ 0x8000_0000);
            assert_eq!(issue(&mut renderer, &mut hw, slot, 0), seed);
        }
        assert_eq!(issue(&mut renderer, &mut hw, 0, 0), 22);
        assert_eq!(renderer.detach(&mut hw, 0), Err(Error::Owned));
        renderer.pause(&mut hw, &mut |_| ()).unwrap();
        renderer.detach(&mut hw, 0).unwrap();
        assert_eq!(
            unsafe { renderer.execute(&mut hw, 0, 0, &[], SubmitOptions::default(), &mut |_| ()) },
            Err(Error::Owned)
        );
        assert_eq!(issue(&mut renderer, &mut hw, 1, 0), 34);
        hw.regs.insert(0x100e60, 1 << 31);
        assert!(renderer.pause(&mut hw, &mut |_| ()).is_err());
        assert_eq!(renderer.current, Some((1, 0)));
        assert_eq!(renderer.detach(&mut hw, 1), Err(Error::Owned));
    }
}
