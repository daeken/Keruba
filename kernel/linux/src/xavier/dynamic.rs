//! CPU 0 owns the private heap and frame service. The heap maps only
//! frames checked out for kernel use. On release its translation is
//! invalidated before a frame can be leased to a process.
use super::super::{
    Perm, pool_leaf, runtime_frames::Pool, runtime_plan::Plan, slabs::Slabs, virtual_buddy::Buddy,
};
use super::super::{REGION_PAGES, REGIONS, SPACES, runtime_plan::ROOT_SPAN};
#[cfg(keruba_x86)]
use super::HEAP;
use super::{KERNEL, PAGE, Table, clear_leaf, publish};
use core::{
    alloc::{GlobalAlloc, Layout},
    cell::UnsafeCell,
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering},
};
use keruba_linux::xavier::FrameMap;

#[path = "boot_memory.rs"]
mod boot;
#[path = "region_pages.rs"]
mod region_pages;
#[cfg(not(any(keruba_xavier, keruba_x86)))]
pub(super) use boot::META as METADATA_START;
#[cfg(keruba_xavier)]
pub(super) use boot::map_inputs;
#[cfg(not(keruba_x86))]
pub(super) use boot::supports_ram;
pub(super) use boot::{BootPages, initialize};
pub(in crate::memory) use region_pages::RegionPages;

#[cfg(not(keruba_x86))]
const HEAP: usize = 256 * ROOT_SPAN;
const PHYSICAL: u64 = 0x0000_00ff_ffff_f000;
const REGION_SLOTS: usize = REGION_PAGES * REGIONS * SPACES;
const _: () = {
    assert!(size_of::<Table>() == PAGE && HEAP.is_multiple_of(256 * ROOT_SPAN));
    assert!(REGION_SLOTS <= super::super::virtual_buddy::MAX_PAGES);
};

// Not reachable from a worker root. An active CPU 0 allocator cannot be
// interrupted by another allocating context. Keep exclusion explicit so
// any accidental re-entry fails before creating a second mutable reference.
struct Owner {
    held: AtomicBool,
    value: UnsafeCell<Option<State>>,
}

// SAFETY: the test-and-set is the sole way to borrow value. The critical
// sections perform no callbacks into the global allocator and never block.
unsafe impl Sync for Owner {}

static OWNER: Owner = Owner {
    held: AtomicBool::new(false),
    value: UnsafeCell::new(None),
};

impl Owner {
    fn borrow<R>(&self, op: impl FnOnce(&mut Option<State>) -> R) -> R {
        assert!(
            !self.held.swap(true, Ordering::Acquire),
            "nested frame operation"
        );
        // SAFETY: this CPU holds the exclusive claim and the borrow cannot
        // escape op. The image is panic-abort and never unwinds.
        let result = op(unsafe { &mut *self.value.get() });
        self.held.store(false, Ordering::Release);
        result
    }
}

struct Pages {
    frames: FrameMap,
    pool: Pool,
    slots: Buddy,
    leaves: &'static mut [Table],
    region_reserve: usize,
    live_region_pages: usize,
}

struct State {
    pages: Pages,
    slabs: Slabs,
}

fn with_pages<R>(op: impl FnOnce(&mut Pages) -> R) -> R {
    OWNER.borrow(|slot| op(&mut slot.as_mut().expect("uninitialized frame pool").pages))
}

pub(in crate::memory) fn with_pool<R>(op: impl FnOnce(&mut Pool) -> R) -> R {
    with_pages(|pages| op(&mut pages.pool))
}

pub(crate) fn pool_bytes() -> (u64, u64) {
    with_pool(|pool| {
        (
            (pool.total() * PAGE) as u64,
            (pool.available() * PAGE) as u64,
        )
    })
}

/// Translate a page table allocated in the privileged heap. Arm callers
/// also pass their identity-mapped early tables through this function.
pub(super) fn table_address(va: usize) -> u64 {
    if va < HEAP {
        return va as u64;
    }
    with_pages(|pages| {
        let page = (va - HEAP) / PAGE;
        let word = pages.leaves[page / 512].get(page % 512);
        assert_eq!(word & !PHYSICAL, KERNEL | 3);
        word & PHYSICAL
    })
}

pub(super) fn frame_address(frame: usize) -> Option<u64> {
    with_pages(|pages| pages.frames.address(frame))
}

#[cfg(keruba_gv11b_gr)]
pub(in crate::memory) fn gpu_frame_address(frame: usize) -> Option<u64> {
    frame_address(frame)
}

pub(super) fn encode_leaf(frame: usize, perm: Perm) -> Option<u64> {
    with_pages(|pages| pool_leaf::encode(&pages.frames, frame, perm))
}

pub(super) fn decode_leaf(word: u64) -> Result<Option<(usize, Perm)>, ()> {
    with_pages(|pages| pool_leaf::decode(&pages.frames, word))
}

fn take_region() -> *mut u8 {
    with_pages(|pages| {
        if pages.pool.available() == 0 {
            return null_mut();
        }
        let Some(slot) = pages.slots.alloc(1, 1) else {
            return null_mut();
        };
        assert!(pages.live_region_pages < REGION_SLOTS);
        pages.live_region_pages += 1;
        pages.map(slot, 1)
    })
}

/// ptr is the live base of a region allocation whose last reference ended.
unsafe fn release_region(ptr: *mut u8) {
    with_pages(|pages| {
        pages.release(ptr, 1, 1);
        pages.live_region_pages -= 1;
    });
}

impl Pages {
    fn take(&mut self, count: usize, alignment: usize) -> *mut u8 {
        if count > self.pool.available() {
            return null_mut();
        }
        // A user mapping preflights only physical pages. Preserve VA for
        // every as-yet unused region slot when the heap aperture is capped.
        let reserve = self.region_reserve.saturating_sub(self.live_region_pages);
        let Some(first) = self.slots.alloc_reserving(count, alignment, reserve) else {
            return null_mut();
        };
        self.map(first, count)
    }

    fn map(&mut self, first: usize, count: usize) -> *mut u8 {
        for page in first..first + count {
            let frame = self.pool.take_heap().expect("preflighted heap allocation");
            let pa = self.frames.address(frame).expect("physical frame");
            let table = &mut self.leaves[page / 512];
            assert_eq!(table.get(page % 512), 0);
            table.set(page % 512, pa | KERNEL | 3);
        }
        publish();
        (HEAP + first * PAGE) as *mut u8
    }

    fn release(&mut self, ptr: *mut u8, count: usize, alignment: usize) {
        let first = (ptr.addr() - HEAP) / PAGE;
        for page in first..first + count {
            let table = &mut self.leaves[page / 512];
            let word = table.get(page % 512);
            assert_eq!(word & !PHYSICAL, KERNEL | 3);
            let frame = self.frames.frame(word & PHYSICAL).expect("physical frame");
            clear_leaf(table, HEAP + page * PAGE);
            // Kernel allocations are always returned dirty. A subsequent
            // user lease must initialize the entire page before publication.
            assert!(self.pool.release_heap(frame));
        }
        assert!(self.slots.free(first, count, alignment));
    }
}

struct Allocator;
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

// SAFETY: each allocation owns a disjoint aligned virtual range and
// exclusive real frames, or one aligned slot in a live slab. The matching
// deallocation consumes the same layout. OOM returns null.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        OWNER.borrow(|slot| {
            let Some(State { pages, slabs }) = slot else {
                return null_mut();
            };
            if Slabs::supports(layout) {
                // SAFETY: take provides an exclusive aligned page or null.
                unsafe { slabs.alloc(layout, || pages.take(1, 1)) }
            } else {
                pages.take(layout.size().div_ceil(PAGE), layout.align().div_ceil(PAGE))
            }
        })
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        OWNER.borrow(|slot| {
            let State { pages, slabs } = slot.as_mut().expect("live allocation");
            if Slabs::supports(layout) {
                // SAFETY: GlobalAlloc requires a live pointer and original layout.
                if let Some(empty) = unsafe { slabs.dealloc(ptr, layout) } {
                    pages.release(empty, 1, 1);
                }
            } else {
                pages.release(
                    ptr,
                    layout.size().div_ceil(PAGE),
                    layout.align().div_ceil(PAGE),
                );
            }
        });
    }
}
