//! Coherent DMA pages for the Xavier graphics VM. CPU0 owns the renderer.
use super::gv11b::render_vm::{Access, Error, Kind, PAGE_BYTES, RenderVm, Slot, TablePage};
use crate::memory::Memory;
use keruba_linux::{
    nouveau::{Ranges, USER_END},
    nvgpu::address_space::XAVIER_SYNC_RO,
    vfs::Result,
};

pub(crate) fn render_barrier() {
    // SAFETY: order direct coherent DMA with the CPU's shared aliases.
    unsafe { core::arch::asm!("dsb sy", options(nostack, preserves_flags)) }
}

pub(crate) fn render_kind(kind: u8) -> bool {
    Kind::uncompressed(kind).is_some()
}

// Inactive roots stay in the identity-mapped kernel BSS. Data pages use
// the scattered frame pool. Keep five table pages for the upper-half GR
// context and its private queue on this topology.
const N: usize = 512;
const PRIVATE: usize = 5;
#[repr(C)]
struct Tables {
    pages: [TablePage; N],
    dma: [u64; N],
    slots: [Slot; N],
}

impl Tables {
    const ZERO: Self = Self {
        pages: [const { TablePage::ZERO }; N],
        dma: [0; N],
        slots: [Slot::EMPTY; N],
    };

    fn empty(&mut self, count: usize) -> Result<RenderVm<'_>> {
        for (entry, page) in self.dma.iter_mut().zip(self.pages.iter()) {
            *entry = core::ptr::from_ref(page).addr() as u64;
            if !(0x8000_0000..=0xffff_f000).contains(entry) {
                return Err(5);
            }
        }
        RenderVm::new(
            &mut self.pages[..count],
            &self.dma[..count],
            &mut self.slots[..count],
        )
        .map_err(errno)
    }
}

static mut STAGING: Tables = Tables::ZERO;

fn errno(err: Error) -> i32 {
    match err {
        Error::Exhausted => 28,
        _ => 22,
    }
}

fn populate(vm: &mut RenderVm<'_>, mem: &Memory, ranges: &Ranges, tegra: bool) -> Result<()> {
    if tegra {
        vm.map_sync_ro(XAVIER_SYNC_RO.base).map_err(errno)?;
        for &id in ranges.syncpoints() {
            let va = keruba_linux::nvgpu::queues::Syncpoint::address(id);
            vm.map_sync_rw(va, id).map_err(errno)?;
        }
    }
    for r in ranges.sparse_ranges() {
        if r.addr + r.bytes > USER_END {
            return Err(22);
        }
        vm.reserve_sparse(r.addr, r.bytes as usize / PAGE_BYTES)
            .map_err(errno)?;
    }
    for b in ranges.bindings() {
        if b.addr + b.bytes > USER_END {
            return Err(22);
        }
        let kind = if tegra {
            Kind::tegra_direct(b.kind)
        } else {
            Kind::uncompressed(b.kind)
        }
        .ok_or(22)?;
        let pages = mem.gpu_pages(*b.backing)?.dma_slice(b.offset, b.bytes)?;
        vm.map_with_cache(b.addr, pages, kind, Access::ReadWrite, b.gpu_cacheable)
            .map_err(errno)?;
    }
    Ok(())
}

/// Validate the complete transaction against real page table storage. An
/// inactive client's authoritative state is the retained software snapshot.
fn stage_render(mem: &Memory, ranges: &Ranges, tegra: bool) -> Result<()> {
    // SAFETY: never submitted to a live GPU. The single CPU0 dispatcher
    // performs all VM_BIND requests and retains no borrow between syscalls.
    let stage = unsafe { &mut *(&raw mut STAGING) };
    let mut vm = stage.empty(N - PRIVATE)?;
    populate(&mut vm, mem, ranges, tegra)
}

use super::super::{counter_hz, runtime::driver_log};
use super::{Blitter, Bus, fence_seed, gv11b, storage_window};
extern crate alloc;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;
use gv11b::{
    Event, gr_push,
    graphics::{PAIRS, Renderer, SubmitOptions},
};
use keruba_linux::nouveau::{PUSHES, submit::Push};
use keruba_linux::nvgpu::events::Observed;
use keruba_linux::nvgpu::queues::{
    ContextBank, GraphicsGroup, LANES, OWNERS, Runlist, Schedule, Transfer, lane_slot,
};
const _: () = assert!(PAIRS * 2 == OWNERS * LANES as usize);

// Keep both original renderer slots available to independent processes.
// Additional physical pairs are provisioned only for active Tegra queues.
fn pairs(owner: usize) -> impl Iterator<Item = usize> {
    (owner..PAIRS).step_by(OWNERS)
}

// The invalidate register requires a low root. Subordinate tables use the
// full GV11B DMA address width and stay pinned in their client-owned Vecs.
static mut ROOTS: [[TablePage; 2]; PAIRS] = [const { [const { TablePage::ZERO }; 2] }; PAIRS];

fn bus() -> Bus {
    // SAFETY: GPU platform admission verified these mappings. Only the
    // serialized CPU0 dispatcher runs user submissions and BPMP calls.
    unsafe {
        Bus::new(counter_hz(), |p| {
            storage_window::alias(p).expect("GPU register")
        })
    }
}

fn trace(e: Event) {
    if let Event::Graphics(label, words) = e {
        driver_log(format_args!("Keruba GR {label}={words:x?}\n"));
    }
}

struct Pool {
    pages: Vec<TablePage>,
    addresses: Vec<u64>,
    slots: Vec<Slot>,
}

impl Pool {
    fn new(root: u64) -> Result<Self> {
        if !(0x8000_0000..=0xffff_f000).contains(&root) {
            return Err(5);
        }
        let mut pages = Vec::new();
        let mut addresses = Vec::new();
        let mut slots = Vec::new();
        pages.try_reserve_exact(N - 1).map_err(|_| 12)?;
        addresses.try_reserve_exact(N).map_err(|_| 12)?;
        slots.try_reserve_exact(N).map_err(|_| 12)?;
        pages.resize_with(N - 1, || TablePage::ZERO);
        slots.resize(N, Slot::EMPTY);
        addresses.push(root);
        addresses.extend(
            pages
                .iter()
                .map(|p| super::super::dynamic::table_address(core::ptr::from_ref(p).addr())),
        );
        Ok(Self {
            pages,
            addresses,
            slots,
        })
    }

    fn empty<'a>(&'a mut self, root: &'a mut TablePage) -> Result<RenderVm<'a>> {
        RenderVm::with_root(root, &mut self.pages, &self.addresses, &mut self.slots).map_err(errno)
    }
}

struct Active {
    tegra: bool,
    pools: [Pool; 2],
    completions: u64,
}

fn root_ptr(slot: usize) -> *mut [TablePage; 2] {
    assert!(slot < PAIRS);
    unsafe { &raw mut ROOTS[slot] }
}

impl Active {
    fn new(slot: usize, tegra: bool) -> Result<Self> {
        let ptr = root_ptr(slot).cast::<TablePage>();
        Ok(Self {
            tegra,
            pools: [
                Pool::new(ptr.addr() as u64)?,
                Pool::new(ptr.wrapping_add(1).addr() as u64)?,
            ],
            completions: 0,
        })
    }

    /// # Safety
    /// The runlist has been withdrawn, and this slot exclusively owns its roots.
    unsafe fn populate(
        &mut self,
        slot: usize,
        mem: &Memory,
        ranges: &Ranges,
    ) -> Result<[RenderVm<'_>; 2]> {
        let [left, right] = unsafe { &mut *root_ptr(slot) };
        let [a, b] = &mut self.pools;
        let mut a = a.empty(left)?;
        let mut b = b.empty(right)?;
        populate(&mut a, mem, ranges, self.tegra)?;
        populate(&mut b, mem, ranges, self.tegra)?;
        Ok([a, b])
    }
}

// CE2 uses its own runlist. The dispatcher issues and completes each job
// synchronously and retains every client pool through uncertain retirement.
struct Running {
    power: Blitter,
    graphics: Option<Renderer>,
    clients: [Option<Active>; PAIRS],
    groups: [ContextBank; OWNERS],
}

impl Running {
    fn pause(&mut self, hw: &mut Bus) -> Result<()> {
        if let Some(gr) = &mut self.graphics {
            gr.pause(hw, &mut trace).map_err(gr_error)?;
        }
        Ok(())
    }

    fn attach(&mut self, slot: usize, mem: &Memory, ranges: &Ranges) -> Result<()> {
        let mut hw = bus();
        self.pause(&mut hw)?;
        let active = self.clients[slot].as_mut().ok_or(5)?;
        // SAFETY: both GR streams are stopped. The CE2 arena is live but
        // only this slot's private method pages are touched. Each new
        // context and its mappings are initialized before first publication.
        unsafe {
            super::Arena::clear_gr_methods(&raw mut super::DMA, slot);
            let mut vms = active.populate(slot, mem, ranges)?;
            if let Some(gr) = &mut self.graphics {
                gr.attach(&mut hw, slot, &mut vms, fence_seed(), &mut trace)
                    .map_err(gr_error)?;
            } else {
                self.graphics = Some(
                    Renderer::open(&mut hw, slot, &mut vms, fence_seed(), &mut trace)
                        .map_err(gr_error)?,
                );
            }
        }
        Ok(())
    }

    fn remap(&mut self, slot: usize, mem: &Memory, ranges: &Ranges) -> Result<()> {
        let mut hw = bus();
        self.pause(&mut hw)?;
        // SAFETY: preempted and synchronized, all pools and RAMINs stay pinned.
        let mut vms = unsafe {
            self.clients[slot]
                .as_mut()
                .ok_or(5)?
                .populate(slot, mem, ranges)?
        };
        self.graphics
            .as_ref()
            .ok_or(5)?
            .remap(&mut hw, slot, &mut vms)
            .map_err(gr_error)
    }

    // This bank is scoped to one live VM, including its extension pairs.
    // Switch images only after a successful FECS save and cache sync. Each
    // lane keeps its own GPFIFO and reports. A normal repeat submission
    // never pauses the renderer or touches the image.
    fn group_context(
        &mut self,
        owner: usize,
        lane: u32,
        group: Option<&GraphicsGroup>,
    ) -> Result<()> {
        let bank = self.groups.get_mut(owner).ok_or(5)?;
        let gr = self.graphics.as_mut().ok_or(5)?;
        // R32 fifo_gv11b.c:gv11b_fifo_init_ramfc_eng_method_buffer
        // assigns one method buffer per runqueue in the TSG. Our lanes
        // have fixed BAR2 addresses, so carry the GR page with the image.
        let main = gr.main_bytes();
        let bytes = main + PAGE_BYTES;
        let transfer = |operation: Transfer<'_>| {
            let mut hw = bus();
            gr.pause(&mut hw, &mut trace).map_err(gr_error)?;
            // SAFETY: the renderer is quiescent, this VM owns both lanes,
            // and only this TSG within the VM has access to the saved bytes.
            unsafe {
                match operation {
                    Transfer::Save(from, out) => {
                        let (slot, idx) = lane_slot(owner, from)?;
                        let (image, method) = out.split_at_mut(main);
                        image.copy_from_slice(gr.saved_main(slot, idx).map_err(gr_error)?);
                        method.copy_from_slice(&*super::Arena::gr_method_page(
                            &raw mut super::DMA,
                            2 * slot + idx,
                        ));
                    }
                    Transfer::Restore(to, saved) => {
                        let (slot, idx) = lane_slot(owner, to)?;
                        let (image, method) = saved.split_at(main);
                        (*super::Arena::gr_method_page(&raw mut super::DMA, 2 * slot + idx))
                            .copy_from_slice(method);
                        gr.restore_main(&mut hw, slot, idx, image)
                            .map_err(gr_error)?;
                    }
                }
            }
            Ok(())
        };
        match group {
            Some(tag) => bank.select(tag, lane, bytes, transfer),
            None => bank.retire(lane, bytes, transfer),
        }
    }

    fn reset_lane(&mut self, slot: usize, idx: usize, mem: &Memory, ranges: &Ranges) -> Result<()> {
        if self.clients[slot].is_none() {
            return Ok(());
        }
        let mut hw = bus();
        self.pause(&mut hw)?;
        let active = self.clients[slot].as_mut().ok_or(5)?;
        // SAFETY: DMA is idle. Leave the sibling root and RAMIN untouched.
        // On error the owner is lost and all backing retained through stop.
        unsafe {
            super::Arena::clear_gr_method(&raw mut super::DMA, 2 * slot + idx);
            let root = &mut (*root_ptr(slot))[idx];
            let mut vm = active.pools[idx].empty(root)?;
            populate(&mut vm, mem, ranges, active.tegra)?;
            self.graphics
                .as_mut()
                .ok_or(5)?
                .reset_lane(&mut hw, slot, idx, &mut vm, fence_seed())
                .map_err(gr_error)?;
        }
        Ok(())
    }

    fn detach(&mut self, slot: usize) -> Result<()> {
        let mut hw = bus();
        self.pause(&mut hw)?;
        // SAFETY: there are no queued jobs after successful withdrawal.
        // Clear both roots and wait for TLB acknowledgement before releasing
        // any lower table or returning control to the BO reaper.
        unsafe {
            root_ptr(slot).write_bytes(0, 1);
        }
        self.graphics
            .as_mut()
            .ok_or(5)?
            .detach(&mut hw, slot)
            .map_err(gr_error)?;
        let completed = self.clients[slot].take().ok_or(5)?.completions;
        driver_log(format_args!(
            "Keruba render closed slot={slot} completions={completed}\n"
        ));
        Ok(())
    }

    fn stop(mut self) -> bool {
        let gr = self
            .graphics
            .take()
            .is_none_or(|g| g.close(&mut bus(), &mut trace).is_ok());
        // Blitter::stop confirms power-off or halts. Keep clients' DMA
        // storage until this returns even if queue withdrawal failed.
        self.power.stop() && gr
    }
}

fn gr_error(e: gv11b::graphics::Error) -> i32 {
    driver_log(format_args!("Keruba render GR {e:?}\n"));
    5
}

struct Engines {
    running: Option<Running>,
    // Occupied without a live Active means this OFD lost its device. Keep
    // that error sticky until its own close, even if CE2 is restarted.
    owners: [Option<usize>; OWNERS],
    #[cfg(feature = "xavier-kms")]
    frames: Option<Vec<u64>>,
}

impl Engines {
    fn power(&mut self) -> Result<&mut Running> {
        if self.running.is_none() {
            #[cfg(feature = "xavier-kms")]
            let pages = self.frames.as_deref();
            #[cfg(not(feature = "xavier-kms"))]
            let pages = None;
            // SAFETY: attachment pins the upload until both engines stop.
            let power = unsafe { Blitter::start(pages) }.ok_or(5)?;
            self.running = Some(Running {
                power,
                graphics: None,
                clients: [const { None }; PAIRS],
                groups: core::array::from_fn(|_| ContextBank::default()),
            });
        }
        self.running.as_mut().ok_or(5)
    }

    fn drawing(&self) -> bool {
        self.running.as_ref().is_some_and(|r| r.graphics.is_some())
    }

    fn stop(&mut self) -> bool {
        self.running.take().is_none_or(Running::stop)
    }

    fn slot(&self, ofd: usize) -> Option<usize> {
        self.owners.iter().position(|owner| *owner == Some(ofd))
    }

    fn retire(&mut self, ofd: usize) {
        let Some(slot) = self.slot(ofd) else {
            return;
        };
        if let Some(running) = &mut self.running
            && running.clients[slot].is_some()
        {
            running.groups[slot] = ContextBank::default();
            if pairs(slot).any(|i| running.clients[i].is_some() && running.detach(i).is_err())
                || running.clients.iter().all(Option::is_none)
            {
                self.stop();
            }
        }
        self.owners[slot] = None;
    }

    fn fail<T>(&mut self) -> Result<T> {
        self.stop();
        Err(5)
    }

    fn install(&mut self, mem: &Memory, ofd: usize, ranges: &Ranges) -> Result<()> {
        stage_render(mem, ranges, ofd >= keruba_linux::fd::MAX_OFD)?;
        if let Some(slot) = self.slot(ofd) {
            let running = self.running.as_mut().ok_or(5)?;
            if running.clients[slot].is_none() {
                return Err(5);
            }
            // Every populated root must observe VM_BIND and syncpoint
            // changes before old backing or a counter can be recycled.
            for i in pairs(slot) {
                if running.clients[i].is_some() && running.remap(i, mem, ranges).is_err() {
                    return self.fail();
                }
            }
        }
        Ok(())
    }

    fn activate(&mut self, mem: &Memory, ofd: usize, ranges: &Ranges) -> Result<usize> {
        let existing = self.slot(ofd);
        if let Some(slot) = existing
            && self
                .running
                .as_ref()
                .is_none_or(|r| r.clients[slot].is_none())
        {
            return Err(5);
        }
        let slot = if let Some(slot) = existing {
            slot
        } else {
            let slot = self.owners.iter().position(Option::is_none).ok_or(16)?;
            let client = Active::new(slot, ofd >= keruba_linux::fd::MAX_OFD)?;
            self.power()?.clients[slot] = Some(client);
            self.owners[slot] = Some(ofd);
            if self
                .running
                .as_mut()
                .ok_or(5)?
                .attach(slot, mem, ranges)
                .is_err()
            {
                self.stop();
                return Err(5);
            }
            driver_log(format_args!(
                "Keruba render opened ofd={ofd} slot={slot} mapped={}\n",
                ranges.bindings().len()
            ));
            slot
        };
        Ok(slot)
    }

    fn activate_lane(
        &mut self,
        mem: &Memory,
        ofd: usize,
        channel: u32,
        ranges: &Ranges,
    ) -> Result<(usize, usize)> {
        let tegra = ofd >= keruba_linux::fd::MAX_OFD;
        if !(1..=if tegra { LANES } else { 2 }).contains(&channel) {
            return Err(22);
        }
        let owner = self.activate(mem, ofd, ranges)?;
        let (slot, idx) = lane_slot(owner, channel)?;
        let running = self.running.as_mut().ok_or(5)?;
        if running.clients[slot].is_none() {
            // Allocate the pair before disturbing any active runlist.
            let active = Active::new(slot, tegra)?;
            running.clients[slot] = Some(active);
            if running.attach(slot, mem, ranges).is_err() {
                self.stop();
                return Err(5);
            }
        }
        Ok((slot, idx))
    }

    fn execute(
        &mut self,
        mem: &Memory,
        ofd: usize,
        channel: u32,
        ranges: &Ranges,
        pushes: &[Push],
        runlist: Runlist,
        schedule: Schedule,
        group: Option<&GraphicsGroup>,
        options: SubmitOptions,
    ) -> Result<Observed> {
        if pushes.is_empty() && options.signal.is_none() {
            return Ok(Observed::default());
        }
        if pushes.len() > PUSHES as usize {
            return Err(22);
        }
        let mut entries = [[0; 2]; PUSHES as usize];
        for (entry, p) in entries.iter_mut().zip(pushes) {
            *entry =
                gr_push::exec_entry(p.va, p.bytes, u32::from(p.no_prefetch)).map_err(|_| 22)?;
        }
        let (slot, idx) = self.activate_lane(mem, ofd, channel, ranges)?;
        let running = self.running.as_mut().ok_or(5)?;
        if let Some(group) = group
            && let Err(error) = running.group_context(slot % OWNERS, channel, Some(group))
        {
            // ENOMEM is possible only during first-use reservation, before
            // transfer. A failed pause or transfer still poisons the device.
            return if error == 12 { Err(error) } else { self.fail() };
        }
        let active = running.clients[slot].as_mut().ok_or(5)?;
        let mut hw = bus();
        let sample =
            active.completions < 3 || active.completions.wrapping_add(1).is_multiple_of(128);
        if sample && let Some(first) = pushes.first() {
            driver_log(format_args!(
                "Keruba render EXEC channel={channel} pushes={} first={:#x}/{} slot={slot} ofd={ofd} runlist={runlist:?}\n",
                pushes.len(),
                first.va,
                first.bytes
            ));
        }
        // SAFETY: owning client, all pushes translated through live GART
        // bindings, one synchronous job at a time. The 0600 render node is
        // for trusted clients on this experimental board image.
        match unsafe {
            let graphics = running.graphics.as_mut().ok_or(5)?;
            let entries = &entries[..pushes.len()];
            graphics
                .schedule(
                    &mut hw,
                    slot,
                    idx,
                    schedule.slice_us,
                    schedule.fecs_compute(),
                    &mut trace,
                )
                .and_then(|()| match runlist {
                    Runlist::Graphics => {
                        graphics.execute(&mut hw, slot, idx, entries, options, &mut trace)
                    }
                    Runlist::Copy => graphics.execute_copy(
                        &mut hw,
                        running.power.copy_session(),
                        slot,
                        idx,
                        entries,
                        options,
                        &mut trace,
                    ),
                })
        } {
            Ok(token) => {
                active.completions += 1;
                if sample {
                    driver_log(format_args!(
                        "Keruba render EXEC done={} channel={channel} token={token:#x} slot={slot} ofd={ofd}\n",
                        active.completions
                    ));
                }
                let events = running.graphics.as_mut().ok_or(5)?.take_events(slot, idx);
                Ok(Observed {
                    semaphore: events.semaphore,
                    nonstall: events.nonstall,
                })
            }
            Err(e) => {
                if !options.disable_dump {
                    driver_log(format_args!(
                        "Keruba render EXEC failed {e:?} channel={channel} slot={slot} lane={idx} runlist={runlist:?} pushes={} prior={}\n",
                        pushes.len(),
                        active.completions
                    ));
                }
                self.fail()
            }
        }
    }
}

impl Drop for Engines {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The card and render nodes share the physical power domain. Only
/// the dispatcher can enter a driver. No mutable access is held while
/// calling into the other DRM endpoint or copying data from userspace.
#[derive(Clone)]
pub(crate) struct Hardware(Rc<RefCell<Engines>>);

impl Hardware {
    pub(crate) fn new() -> Self {
        Self(Rc::new(RefCell::new(Engines {
            running: None,
            owners: [None; OWNERS],
            #[cfg(feature = "xavier-kms")]
            frames: None,
        })))
    }

    pub(crate) fn validate_tegra_vm(&self, mem: &Memory) -> Result<()> {
        stage_render(mem, &Ranges::new(), true)
    }

    pub(crate) fn syncpoint(&self, id: u32) -> Result<u32> {
        let mut engine = self.0.borrow_mut();
        Blitter::syncpoint(engine.running.as_mut().map(|r| &mut r.power), id)
    }

    /// The serialized dispatcher reaches this only between completed
    /// jobs. A powered-off GV11B has no outstanding writes or L2 state.
    pub(crate) fn cache_control(&self, op: keruba_linux::nvgpu::Flush) -> Result<()> {
        let mut engine = self.0.borrow_mut();
        if engine.running.is_some()
            && gv11b::hub::cache_control(&mut bus(), op.l2, op.invalidate, op.fb).is_err()
        {
            return engine.fail();
        }
        render_barrier();
        Ok(())
    }

    /// GPCCLK is shared with all display and rendering clients. Sample
    /// it through the BPMP channel already owned by the live session.
    pub(crate) fn clock_state(&self) -> Result<[Option<u64>; 3]> {
        let mut engine = self.0.borrow_mut();
        if let Some(running) = &mut engine.running {
            running.power.clock_state()
        } else {
            Blitter::idle_clock_state()
        }
    }

    pub(crate) fn retire(&self, ofd: usize) {
        self.0.borrow_mut().retire(ofd)
    }

    pub(crate) fn install(&self, mem: &Memory, ofd: usize, ranges: &Ranges) -> Result<()> {
        self.0.borrow_mut().install(mem, ofd, ranges)
    }

    /// Pin the complete hardware context before admitting deterministic
    /// submissions. An idle pristine context can be released. Keep used
    /// contexts live to preserve state until their final AS close.
    pub(crate) fn queue_power(
        &self,
        mem: &Memory,
        ofd: usize,
        ranges: &Ranges,
        pin: bool,
    ) -> Result<()> {
        let mut engines = self.0.borrow_mut();
        if pin {
            return engines.activate(mem, ofd, ranges).map(|_| ());
        }
        if let Some(slot) = engines.slot(ofd)
            && let Some(running) = engines.running.as_ref()
            && running.clients[slot].is_some()
            && pairs(slot).all(|i| {
                running.clients[i]
                    .as_ref()
                    .is_none_or(|active| active.completions == 0)
            })
        {
            engines.retire(ofd);
        }
        Ok(())
    }

    /// Allocate the actual GR context before returning ALLOC_OBJ_CTX.
    pub(crate) fn activate_lane(
        &mut self,
        mem: &Memory,
        ofd: usize,
        lane: u32,
        ranges: &Ranges,
    ) -> Result<()> {
        self.0
            .borrow_mut()
            .activate_lane(mem, ofd, lane, ranges)
            .map(|_| ())
    }

    pub(crate) fn reset_lane(&self, mem: &Memory, ofd: usize, lane: u32, ranges: &Ranges) {
        let mut engines = self.0.borrow_mut();
        let Some(owner) = engines.slot(ofd) else {
            return;
        };
        let Some(running) = engines.running.as_mut() else {
            return;
        };
        if lane_slot(owner, lane)
            .and_then(|(slot, idx)| {
                running.group_context(owner, lane, None)?;
                running.reset_lane(slot, idx, mem, ranges)
            })
            .is_err()
        {
            // Enter sticky device loss, including if another render client
            // was active when its runlist could not be withdrawn.
            engines.stop();
        }
    }

    pub(crate) fn execute(
        &mut self,
        mem: &Memory,
        ofd: usize,
        channel: u32,
        ranges: &Ranges,
        pushes: &[Push],
    ) -> Result<()> {
        self.0
            .borrow_mut()
            .execute(
                mem,
                ofd,
                channel,
                ranges,
                pushes,
                Runlist::Graphics,
                Schedule::INITIAL,
                None,
                SubmitOptions::default(),
            )
            .map(|_| ())
    }

    pub(crate) fn execute_tegra(
        &self,
        mem: &Memory,
        job: &keruba_linux::nvgpu::queues::Job<'_>,
        signal: Option<(u32, bool)>,
    ) -> Result<Observed> {
        let signal = match signal {
            None => None,
            Some((id, wfi)) => {
                if !job.ranges.syncpoints().contains(&id) {
                    return Err(22);
                }
                Some(gr_push::Signal {
                    va: keruba_linux::nvgpu::queues::Syncpoint::address(id),
                    wfi,
                })
            }
        };
        let wd = job.watchdog;
        let options = SubmitOptions {
            signal,
            stalled_ms: wd.enabled.then_some(wd.limit_ms),
            disable_dump: wd.disable_dump,
        };
        self.0.borrow_mut().execute(
            mem,
            job.owner,
            job.lane,
            job.ranges,
            job.pushes,
            job.runlist,
            job.schedule,
            job.graphics_group.as_ref(),
            options,
        )
    }
}

#[cfg(feature = "xavier-kms")]
impl Hardware {
    /// # Safety
    /// The caller owns the validated display, keeps all upload pages
    /// pinned until detach_display, and writes them only between jobs.
    pub(crate) unsafe fn attach_display(&self, frames: Vec<u64>) -> Result<()> {
        let mut engines = self.0.borrow_mut();
        if engines.frames.is_some() || engines.running.is_some() {
            return Err(16);
        }
        engines.frames = Some(frames);
        Ok(())
    }

    pub(crate) fn blit(&self) -> bool {
        let mut engines = self.0.borrow_mut();
        if engines.frames.is_none() {
            return false;
        }
        if engines.power().is_ok_and(|session| session.power.blit()) {
            return true;
        }
        // An incomplete CE2 transfer requires a full power cycle. Do not
        // submit further work to a renderer whose state was discarded.
        engines.stop();
        false
    }

    pub(crate) fn finish_display(&self) -> bool {
        let mut engines = self.0.borrow_mut();
        // The copy completed synchronously, so the CPU can restore the
        // original framebuffer even when the GR client remains active.
        engines.drawing() || engines.stop()
    }

    pub(crate) fn detach_display(&self) {
        let mut engines = self.0.borrow_mut();
        engines.stop();
        engines.frames = None;
    }
}
