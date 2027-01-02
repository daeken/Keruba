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
