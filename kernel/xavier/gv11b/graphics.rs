//! CPU0 owns GR from power-up through final release. Boot uses a single
//! test surface. The render path retains independent contexts for Mesa's
//! uploads and rendering and schedules one hardware runlist at a time.
//! Related R32.6.1 nvgpu paths: gk20a/gr_gk20a.c:gk20a_init_gr_prepare,
//! common/mc/mc_gm20b.c:gm20b_mc_reset, gp106/pmu_gp106.c:gp106_pmu_engine_reset.
use super::super::storage_map::gpu;
use super::{BASE, Event, Io, acr, firmware, gr_topology, netlist, reservation, top};
use super::{gr_boot, gr_device, gr_image, gr_methods, gr_platform, gr_tables, hub};
use super::{gr_exec, render_vm::RenderVm};
use core::sync::atomic::{AtomicBool, Ordering};

const GR: u32 = 1 << 12;
const GR_COPY: u32 = (1 << 6) | (1 << 7); // LCE0 and LCE1 share runlist 0.
const GRAPHICS: u32 = GR | GR_COPY | (1 << 27) | (1 << 28); // PGRAPH, BLG, PERFMON
const ENGINE: usize = BASE + 0x10a3c0;
const PMU: usize = BASE + 0x10a000;
const FECS: usize = BASE + 0x409000;
const GPCCS: usize = BASE + 0x41a000;

static mut STORAGE: gr_image::Storage = gr_image::Storage::ZERO;
static mut SECOND: gr_image::Storage = gr_image::Storage::ZERO;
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
    vm: Option<&mut RenderVm<'_>>,
    report: &mut impl FnMut(Event),
) -> Result<gr_image::Prepared, Error> {
    let storage = &raw mut STORAGE;
    // SAFETY: CPU0 owns this pinned allocation. No controller has been
    // given this PDB or RAMIN. prepare returns a value with no references.
    let dma = storage.addr() as u64;
    let pce = hw.read(BASE + 0x104028);
    let p = unsafe {
        match vm {
            Some(vm) => (*storage).prepare_render(dma, bytes as usize, topology, pce, vm),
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
    let saved = golden(hw, &net, &topology, sizes.golden_bytes, vm, report);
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
    let result = inspect(hw, None, report).and_then(|(prepared, _)| {
        // SAFETY: CPU0 is the sole owner and all context transfers retired.
        unsafe {
            super::gr_draw::draw(hw, &raw mut STORAGE, &prepared, seed, |name, values| {
                report(Event::Graphics(name, values))
            })
        }
        .map_err(Error::Draw)
    });
    reset.restore(hw, report)?;
    result
}

/// Both logical channels use GR runlist 0. They own distinct RAMIN, USERD,
/// FECS context and PDB pages. The same CHID is reused only after preemption,
/// withdrawal and unbind have completed. CE2 stays bound on runlist 1.
#[must_use = "retire GR and release its power domain before reusing any backing"]
pub struct Renderer {
    reset: Reset,
    streams: [gr_exec::Stream; 2],
    roots: [u32; 2],
    bytes: usize,
    current: Option<usize>,
}

fn storage(index: usize) -> *mut gr_image::Storage {
    match index {
        0 => &raw mut STORAGE,
        1 => &raw mut SECOND,
        _ => unreachable!(),
    }
}

impl Renderer {
    /// # Safety
    /// Exclusive CPU0/GR ownership, both VMs in pinned coherent allocations,
    /// upper halves vacant, previous power cycle confirmed off. Keep all DMA
    /// backing until close AND domain release, even on a failed open.
    pub unsafe fn open(
        hw: &mut impl Io,
        first: &mut RenderVm<'_>,
        second: &mut RenderVm<'_>,
        seed: u32,
        report: &mut impl FnMut(Event),
    ) -> Result<Self, Error> {
        let reset = enable(hw, report)?;
        let start = (|| {
            let (a, topology) = inspect(hw, Some(first), report)?;
            let bytes = a.layout.context.image_bytes;
            let dst = storage(1);
            // SAFETY: the initial FECS save and L2 writes have completed.
            // Neither of these channels has been placed on a runlist. Only
            // the canonical image prefix is copied. Both use the same VAs
            // for the private allocations, backed by disjoint physical RAM.
            let b = unsafe {
                let prepared = (*dst)
                    .prepare_render(
                        dst.addr() as u64,
                        bytes,
                        &topology,
                        hw.read(BASE + 0x104028),
                        second,
                    )
                    .map_err(Error::Image)?;
                core::ptr::copy_nonoverlapping(
                    (&raw const (*storage(0)).memory.golden).cast::<u8>(),
                    (&raw mut (*dst).memory.golden).cast::<u8>(),
                    bytes,
                );
                (*dst).install(&prepared).map_err(Error::Image)?;
                prepared
            };
            let roots = [a.layout.root_dma, b.layout.root_dma];
            if roots[0] == roots[1] || roots.iter().any(|&root| root > u32::MAX as u64) {
                return Err(Error::Image(gr_image::Error::Dma));
            }
            let roots = roots.map(|v| v as u32);
            hw.barrier();
            hub::graphics_root(hw, roots[1]).map_err(Error::Coherence)?;
            report(Event::Graphics(
                "render roots and instances",
                [roots[0], roots[1], a.instance(), b.instance()],
            ));
            let streams = [
                gr_exec::Stream::new(&a, seed).map_err(Error::Execute)?,
                gr_exec::Stream::new(&b, seed ^ 0x8000_0000).map_err(Error::Execute)?,
            ];
            Ok((streams, roots, bytes))
        })();
        match start {
            Ok((streams, roots, bytes)) => Ok(Self {
                reset,
                streams,
                roots,
                bytes,
                current: None,
            }),
            Err(e) => {
                reset.restore(hw, report)?;
                Err(e)
            }
        }
    }

    pub fn pause(&mut self, hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<(), Error> {
        if let Some(i) = self.current {
            self.streams[i]
                .stop(hw, |k, v| report(Event::Graphics(k, v)))
                .map_err(Error::Execute)?;
            self.current = None;
        }
        Ok(())
    }

    /// Reinstall the fixed upper half of both roots after a quiescent VM
    /// update. Refuse to resume until both invalidations are acknowledged.
    pub fn remap<'a>(
        &self,
        hw: &mut impl Io,
        first: &mut RenderVm<'a>,
        second: &mut RenderVm<'a>,
    ) -> Result<(), Error> {
        if self.current.is_some() {
            return Err(Error::Owned);
        }
        for (i, vm) in [first, second].into_iter().enumerate() {
            if vm.root_dma() != self.roots[i] as u64 {
                return Err(Error::Image(gr_image::Error::Dma));
            }
            super::gr_vm::FirstGr::<{ gr_image::CAPACITY }>::map_render(
                storage(i).addr() as u64,
                self.bytes,
                vm,
            )
            .map_err(|e| Error::Image(gr_image::Error::Mapping(e)))?;
        }
        hw.barrier();
        for root in self.roots {
            hub::graphics_root(hw, root).map_err(Error::Coherence)?;
        }
        Ok(())
    }

    /// # Safety
    /// Each descriptor references a pinned command span in the current VM.
    /// Only the trusted, single-owner client may supply raw method streams.
    pub unsafe fn execute(
        &mut self,
        hw: &mut impl Io,
        index: usize,
        entries: &[[u32; 2]],
        report: &mut impl FnMut(Event),
    ) -> Result<u32, Error> {
        if index >= self.streams.len() {
            return Err(Error::Owned);
        }
        if self.current != Some(index) {
            self.pause(hw, report)?;
            hw.barrier();
            hub::graphics_root(hw, self.roots[index]).map_err(Error::Coherence)?;
            self.current = Some(index);
            // SAFETY: previous queue retired. The private pages belong to
            // this stream until the enclosing session powers down.
            unsafe { self.streams[index].bind(hw, |k, v| report(Event::Graphics(k, v))) }
                .map_err(Error::Execute)?;
        }
        // SAFETY: validated spans held by the open description. The queue
        // is bound to this storage and the CPU serializes all publications.
        unsafe {
            self.streams[index].issue(hw, storage(index), entries, |k, v| {
                report(Event::Graphics(k, v))
            })
        }
        .map_err(Error::Execute)
    }

    pub fn close(mut self, hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<(), Error> {
        let stopped = self.pause(hw, report);
        self.reset.restore(hw, report)?;
        stopped
    }
}
