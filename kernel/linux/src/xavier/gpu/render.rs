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

use super::super::{counter_hz, poweroff, runtime::driver_log};
use super::{Bus, DMA, Lease, bpmp, fence_seed, gv11b, storage_window};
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

fn released(e: Event, off: &mut bool) {
    if let Event::Released(state) = e {
        *off = !state.powered;
        driver_log(format_args!("Keruba render released {state:?}\n"));
    }
}

fn require_off(off: bool) {
    if !off {
        // Some of the aliases may outlive the process. Never let the CPU
        // reclaim a frame while the domain could still be issuing DMA.
        driver_log(format_args!(
            "Keruba render power release uncertain, resetting\n"
        ));
        poweroff()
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
    _lease: Lease,
    ofd: usize,
    fw: bpmp::Channel,
    power: gv11b::Session,
    graphics: Renderer,
    completions: u64,
}

impl Active {
    fn start(mem: &Memory, ofd: usize, ranges: &Ranges) -> Result<Self> {
        let lease = Lease::acquire().ok_or(16)?;
        let mut hw = bus();
        let mut fw = bpmp::Channel::open(&mut hw).map_err(|_| 5)?;
        let seed = fence_seed();
        let ptr = &raw mut DMA;
        // SAFETY: CPU0 holds the exclusive GPU lease, before power acquisition.
        let [mut left, mut right] = unsafe { roots(mem, ranges)? };
        let base = u32::try_from(ptr.addr()).map_err(|_| 5)?;
        // SAFETY: no session active and the previous owner confirmed power-off.
        let dma = unsafe { (*ptr).prepare(base, seed) }.ok_or(5)?;
        let mut off = false;
        let power = match gv11b::Session::open(&mut hw, &mut fw, false, dma, seed, &mut |e| {
            released(e, &mut off)
        }) {
            Ok(session) => session,
            Err(err) => {
                driver_log(format_args!("Keruba render power open {err:?}\n"));
                require_off(off);
                return Err(5);
            }
        };
        // SAFETY: domain acquired, CE2 idle. Both PDBs are pinned and the
        // entire upper half of both address spaces is reserved for GR.
        let graphics =
            match unsafe { Renderer::open(&mut hw, &mut left, &mut right, seed, &mut trace) } {
                Ok(active) => active,
                Err(err) => {
                    driver_log(format_args!("Keruba render GR open {err:?}\n"));
                    let _ = power.close(&mut hw, &mut fw, &mut |e| released(e, &mut off));
                    require_off(off);
                    return Err(5);
                }
            };
        driver_log(format_args!(
            "Keruba render opened ofd={ofd} mapped={}\n",
            ranges.bindings().len()
        ));
        Ok(Self {
            _lease: lease,
            ofd,
            fw,
            power,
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

    fn close(mut self) {
        let mut hw = bus();
        let mut off = false;
        let gr = self.graphics.close(&mut hw, &mut trace);
        let power = self
            .power
            .close(&mut hw, &mut self.fw, &mut |e| released(e, &mut off));
        require_off(off);
        driver_log(format_args!(
            "Keruba render closed completions={} gr={gr:?} domain={power:x?}\n",
            self.completions
        ));
    }
}

pub(crate) struct Hardware {
    active: Option<Active>,
    lost: bool,
}

impl Hardware {
    pub(crate) const fn new() -> Self {
        Self {
            active: None,
            lost: false,
        }
    }

    pub(crate) fn retire(&mut self) {
        if let Some(active) = self.active.take() {
            active.close();
        }
        self.lost = false;
    }

    fn fail(&mut self) -> Result<()> {
        self.retire();
        self.lost = true;
        Err(5)
    }

    pub(crate) fn install(&mut self, mem: &Memory, ofd: usize, ranges: &Ranges) -> Result<()> {
        // Preflight all address spans before withdrawing or modifying a
        // live root. An unsuccessful plan keeps all previous mappings.
        stage_render(mem, ranges)?;
        if let Some(active) = &mut self.active
            && active.ofd == ofd
            && active.remap(mem, ranges).is_err()
        {
            return self.fail();
        }
        Ok(())
    }

    pub(crate) fn execute(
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
        if self.active.is_none() {
            self.active = Some(Active::start(mem, ofd, ranges)?);
        }
        let active = self.active.as_mut().ok_or(5)?;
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
