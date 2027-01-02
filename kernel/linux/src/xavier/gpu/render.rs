//! Coherent DMA pages for the Xavier graphics VM. CPU0 owns the renderer.
use super::gv11b::render_vm::{Access, Error, Kind, PAGE_BYTES, RenderVm, Slot, TablePage};
use crate::memory::Memory;
use keruba_linux::{
    nouveau::{Ranges, USER_END},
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

fn populate(vm: &mut RenderVm<'_>, mem: &Memory, ranges: &Ranges) -> Result<()> {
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
        let kind = Kind::uncompressed(b.kind).ok_or(22)?;
        let pages = mem.gpu_pages(*b.backing)?.dma_slice(b.offset, b.bytes)?;
        vm.map(b.addr, pages, kind, Access::ReadWrite)
            .map_err(errno)?;
    }
    Ok(())
}

/// Validate the complete transaction against real page table storage. An
/// inactive client's authoritative state is the retained software snapshot.
pub(crate) fn stage_render(mem: &Memory, ranges: &Ranges) -> Result<()> {
    // SAFETY: never submitted to a live GPU. The single CPU0 dispatcher
    // performs all VM_BIND requests and retains no borrow between syscalls.
    let stage = unsafe { &mut *(&raw mut STAGING) };
    let mut vm = stage.empty(N - PRIVATE)?;
    populate(&mut vm, mem, ranges)
}

use super::super::{counter_hz, runtime::driver_log};
use super::{Blitter, Bus, fence_seed, gv11b, storage_window};
extern crate alloc;
use alloc::rc::Rc;
#[cfg(feature = "xavier-kms")]
use alloc::vec::Vec;
use core::cell::RefCell;
use gv11b::{Event, gr_push, graphics::Renderer};
use keruba_linux::nouveau::{PUSHES, submit::Push};

static mut ROOTS: [Tables; 2] = [const { Tables::ZERO }; 2];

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

/// # Safety
/// Lease must cover the whole operation. The physical queue must be fully
/// withdrawn before this function touches the root or its lower tables.
unsafe fn roots<'a>(mem: &Memory, ranges: &Ranges) -> Result<[RenderVm<'a>; 2]> {
    // SAFETY: CPU0 has exclusive access to these inactive, static pages.
    let [left, right] = unsafe { &mut *(&raw mut ROOTS) };
    let mut a = left.empty(N)?;
    let mut b = right.empty(N)?;
    populate(&mut a, mem, ranges)?;
    populate(&mut b, mem, ranges)?;
    Ok([a, b])
}

struct Active {
    ofd: usize,
    graphics: Renderer,
    completions: u64,
}

impl Active {
    /// A live CE2 session holds the GPU lease, clocks and power and has
    /// already validated the GPU identity. GR has its own RAMINs and
    /// runlist. The controller below ensures GR closes before CE2.
    fn start(mem: &Memory, ofd: usize, ranges: &Ranges, _power: &Blitter) -> Result<Self> {
        let mut hw = bus();
        let seed = fence_seed();
        // SAFETY: the power session is live, no GR instance exists and the
        // dispatcher holds exclusive control of both queues.
        let [mut left, mut right] = unsafe { roots(mem, ranges)? };
        // SAFETY: CE2 is idle. Both PDBs are pinned and the entire upper
        // half of both address spaces is reserved for GR.
        let graphics = unsafe { Renderer::open(&mut hw, &mut left, &mut right, seed, &mut trace) }
            .map_err(|err| {
                driver_log(format_args!("Keruba render GR open {err:?}\n"));
                5
            })?;
        driver_log(format_args!(
            "Keruba render opened ofd={ofd} mapped={}\n",
            ranges.bindings().len()
        ));
        Ok(Self {
            ofd,
            graphics,
            completions: 0,
        })
    }

    fn remap(&mut self, mem: &Memory, ranges: &Ranges) -> Result<()> {
        let mut hw = bus();
        self.graphics.pause(&mut hw, &mut trace).map_err(|e| {
            driver_log(format_args!("Keruba render pause {e:?}\n"));
            5
        })?;
        // SAFETY: successful preemption, withdrawal and cache synchronization.
        // The unmodified pinned RAMIN and saved context will be reused.
        let [mut a, mut b] = unsafe { roots(mem, ranges)? };
        self.graphics.remap(&mut hw, &mut a, &mut b).map_err(|e| {
            driver_log(format_args!("Keruba render remap {e:?}\n"));
            5
        })
    }

    fn close(self) -> bool {
        let mut hw = bus();
        let gr = self.graphics.close(&mut hw, &mut trace);
        driver_log(format_args!(
            "Keruba render closed completions={} gr={gr:?}\n",
            self.completions
        ));
        gr.is_ok()
    }
}

// A graphics context can only exist under a live power session. Display
// uploads and render commands are synchronous on the CPU0 dispatcher, so
// the other queue has no outstanding requests when a submission begins.
struct Running {
    power: Blitter,
    render: Option<Active>,
}

impl Running {
    fn stop(self) -> bool {
        let gr = self.render.is_none_or(Active::close);
        // Always release power, even after an unsuccessful GR stop.
        self.power.stop() && gr
    }
}

struct Engines {
    running: Option<Running>,
    lost: bool,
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
            // SAFETY: attach_display pins the upload until detach_display
            // has stopped both queues. A headless session never issues CE2.
            let power = unsafe { Blitter::start(pages) }.ok_or(5)?;
            self.running = Some(Running {
                power,
                render: None,
            });
        }
        self.running.as_mut().ok_or(5)
    }

    fn drawing(&self) -> bool {
        self.running.as_ref().is_some_and(|r| r.render.is_some())
    }

    fn stop(&mut self) -> bool {
        self.running.take().is_none_or(Running::stop)
    }

    fn retire(&mut self) {
        if self.drawing() {
            self.stop();
        }
        self.lost = false;
    }

    fn fail(&mut self) -> Result<()> {
        self.stop();
        self.lost = true;
        Err(5)
    }

    fn install(&mut self, mem: &Memory, ofd: usize, ranges: &Ranges) -> Result<()> {
        // Preflight all address spans before withdrawing or modifying a
        // live root. An unsuccessful plan keeps all previous mappings.
        stage_render(mem, ranges)?;
        if let Some(active) = self.running.as_mut().and_then(|r| r.render.as_mut())
            && active.ofd == ofd
            && active.remap(mem, ranges).is_err()
        {
            return self.fail();
        }
        Ok(())
    }

    fn execute(
        &mut self,
        mem: &Memory,
        ofd: usize,
        channel: u32,
        ranges: &Ranges,
        pushes: &[Push],
    ) -> Result<()> {
        if self.lost {
            return Err(5);
        }
        if pushes.is_empty() {
            return Ok(());
        }
        if pushes.len() > PUSHES as usize || !(1..=2).contains(&channel) {
            return Err(22);
        }
        let mut entries = [[0; 2]; PUSHES as usize];
        for (entry, p) in entries.iter_mut().zip(pushes) {
            *entry =
                gr_push::exec_entry(p.va, p.bytes, u32::from(p.no_prefetch)).map_err(|_| 22)?;
        }
        let running = self.power()?;
        if running.render.is_none() {
            let Ok(active) = Active::start(mem, ofd, ranges, &running.power) else {
                return self.fail();
            };
            running.render = Some(active);
        }
        let active = running.render.as_mut().ok_or(5)?;
        if active.ofd != ofd {
            return Err(16);
        }
        let mut hw = bus();
        let first = pushes[0];
        driver_log(format_args!(
            "Keruba render EXEC channel={channel} pushes={} first={:#x}/{}\n",
            pushes.len(),
            first.va,
            first.bytes
        ));
        // SAFETY: owning client, all pushes translated through live GART
        // bindings, one synchronous job at a time. The 0600 render node is
        // for trusted clients on this experimental board image.
        match unsafe {
            active.graphics.execute(
                &mut hw,
                (channel - 1) as usize,
                &entries[..pushes.len()],
                &mut trace,
            )
        } {
            Ok(token) => {
                active.completions += 1;
                driver_log(format_args!(
                    "Keruba render EXEC done={} channel={channel} token={token:#x}\n",
                    active.completions
                ));
                Ok(())
            }
            Err(e) => {
                driver_log(format_args!("Keruba render EXEC failed {e:?}\n"));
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
            lost: false,
            #[cfg(feature = "xavier-kms")]
            frames: None,
        })))
    }

    pub(crate) fn retire(&mut self) {
        self.0.borrow_mut().retire()
    }

    pub(crate) fn install(&mut self, mem: &Memory, ofd: usize, ranges: &Ranges) -> Result<()> {
        self.0.borrow_mut().install(mem, ofd, ranges)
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
            .execute(mem, ofd, channel, ranges, pushes)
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
        let drawing = engines.drawing();
        if engines.power().is_ok_and(|session| session.power.blit()) {
            return true;
        }
        // An incomplete CE2 transfer requires a full power cycle. Do not
        // submit further work to a renderer whose state was discarded.
        engines.stop();
        engines.lost |= drawing;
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
        if engines.drawing() {
            engines.lost = true;
        }
        engines.stop();
        engines.frames = None;
    }
}
