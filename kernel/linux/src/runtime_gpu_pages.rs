//! Page leases shared by the CPU MMU and the Xavier render VM.
//!
//! Every allocation owns one shared-frame reference per page. Render handles,
//! GPU bindings and in-flight work retain the allocation token. CPU aliases
//! retain their individual frames through the ordinary shared mapping path.
//! The render service must hold its tokens through quiescence and completed
//! GPU TLB invalidation, including when channel retirement fails.

extern crate alloc;

use self::alloc::{
    rc::{Rc, Weak},
    vec::Vec,
};
use super::{
    Memory, NO_MEMORY, PAGE, Perm, Result, Space, platform::dynamic, shared::Entry, with_pool,
};
use core::ops::Range;
use keruba_linux::xavier::storage_window::prime::valid_dma;

const EINVAL: i32 = 22;
const ENOENT: i32 = 2;
const EEXIST: i32 = 17;
const EACCES: i32 = 13;

pub(crate) struct GpuPages {
    owner: Weak<usize>,
    frames: Vec<u32>,
    dma: Vec<u64>,
    file_backed: bool,
}

impl GpuPages {
    /// The Xavier GPU addresses are physical addresses, without an IOMMU
    /// translation. Keep the BO borrowed through the last CPU invalidation.
    #[cfg(feature = "xavier-kms")]
    pub(super) fn scanout(&self, count: usize) -> Result<core::slice::Chunks<'_, u64>> {
        keruba_linux::xavier::storage_window::prime::batches(&self.dma, count).ok_or(EINVAL)
    }

    /// DMA addresses in BO page order, including discontiguous backing.
    pub(crate) fn dma_slice(&self, offset: u64, bytes: u64) -> Result<&[u64]> {
        self.dma.get(page_range(offset, bytes)?).ok_or(EINVAL)
    }
}

pub(super) struct Store {
    slots: Vec<Option<GpuPages>>,
    first_free: usize,
}

impl Store {
    pub(super) const fn new() -> Self {
        Self {
            slots: Vec::new(),
            first_free: 0,
        }
    }

    fn reserve(&mut self) -> Result<usize> {
        let slot = self.first_free;
        if slot == self.slots.len() {
            self.slots.try_reserve(1).map_err(|_| NO_MEMORY)?;
        }
        Ok(slot)
    }

    fn insert(&mut self, slot: usize, pages: GpuPages) {
        assert_eq!(slot, self.first_free);
        if slot == self.slots.len() {
            self.slots.push(Some(pages));
        } else {
            assert!(self.slots[slot].replace(pages).is_none());
        }
        self.first_free += 1;
        while self.slots.get(self.first_free).is_some_and(Option::is_some) {
            self.first_free += 1;
        }
    }

    fn live(&self, id: usize) -> Result<&GpuPages> {
        self.slots
            .get(id)
            .and_then(Option::as_ref)
            .filter(|pages| pages.owner.strong_count() != 0)
            .ok_or(ENOENT)
    }

    fn take_unused(&mut self, slot: usize) -> Option<GpuPages> {
        let entry = &mut self.slots[slot];
        if entry.as_ref()?.owner.strong_count() != 0 {
            return None;
        }
        self.first_free = self.first_free.min(slot);
        entry.take()
    }
}

impl Memory {
    /// Allocate zeroed 4 KiB data pages for the admitted coherent, direct-DMA
    /// Xavier device. The caller retains the returned token for every GPU
    /// mapping and job that may still access the backing.
    pub(crate) fn allocate_gpu_pages(&mut self, bytes: u64) -> Result<Rc<usize>> {
        let count = page_range(0, bytes)?.end;
        if count >= self.available() {
            return Err(NO_MEMORY);
        }
        let mut frames = Vec::new();
        let mut dma = Vec::new();
        frames.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
        dma.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
        let index = self.gpu_store.reserve()?;
        // Heap metadata also consumes managed frames. Include one spare page
        // for Rc's marker, since the small-object slab may have to grow.
        if count >= self.available() {
            return Err(NO_MEMORY);
        }
        let mut identities = self.reserve_ids(count as u64)?;
        let lease = Rc::new(index);
        for _ in 0..count {
            let frame = with_pool(|pool| pool.take_shared()).expect("preflighted GPU frame");
            let Some(address) = dynamic::gpu_frame_address(frame).filter(|&p| valid_dma(p)) else {
                assert!(with_pool(|pool| pool.release_shared(frame)));
                self.release_gpu_frames(&frames);
                return Err(NO_MEMORY);
            };
            let pinned = self.shared.gpu_frames();
            pinned.occupy(frame, identities.take());
            pinned.retain(frame);
            self.mmu.zero_shared(frame);
            frames.push(u32::try_from(frame).expect("shared frame ID"));
            dma.push(address);
        }
        self.gpu_store.insert(
            index,
            GpuPages {
                owner: Rc::downgrade(&lease),
                frames,
                dma,
                file_backed: false,
            },
        );
        Ok(lease)
    }

    /// Pin an existing writable MAP_SHARED memfd range for coherent DMA.
    /// Never save a user pointer. All admission and allocation finishes
    /// before the first extra reference is taken, while aliases are stable.
    pub(crate) fn pin_gpu_mapping(
        &mut self,
        space: &Space,
        fs: &keruba_linux::vfs::Vfs<'_>,
        address: u64,
        bytes: u64,
    ) -> Result<Rc<usize>> {
        self.authorize(space);
        assert!(!self.runs.must_wait());
        let count = page_range(address, bytes)?.len();
        let start = usize::try_from(address).map_err(|_| EINVAL)?;
        let end = usize::try_from(address + bytes).map_err(|_| EINVAL)?;
        if !Self::valid(start, end) || count > space.shared {
            return Err(EINVAL);
        }
        let (node, first, Perm::Write, true) = self.shared_file_page(space, start).ok_or(95)?
        else {
            return Err(EACCES);
        };
        // The cache's inode pin prevents shrink, including after the
        // original mapping and file descriptor have both disappeared.
        fs.memfd_seals(node).map_err(|_| 95)?;
        let len = fs.stat(node)?.size;
        if (first as u64)
            .checked_add(bytes)
            .is_none_or(|stop| stop > len)
        {
            return Err(EINVAL);
        }
        let mut frames = Vec::new();
        let mut dma = Vec::new();
        frames.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
        dma.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
        let index = self.gpu_store.reserve()?;
        for va in (start..end).step_by(PAGE) {
            let offset = first + (va - start);
            if self.shared_file_page(space, va) != Some((node, offset, Perm::Write, true)) {
                return Err(EINVAL);
            }
            let frame = self.alias(space, va).ok_or(EINVAL)?.index();
            let physical = dynamic::gpu_frame_address(frame)
                .filter(|&p| valid_dma(p))
                .ok_or(EINVAL)?;
            frames.push(u32::try_from(frame).map_err(|_| EINVAL)?);
            dma.push(physical);
        }
        let lease = Rc::new(index);
        for &frame in &frames {
            self.shared.pin_gpu_file(frame as usize);
        }
        super::render_barrier();
        self.gpu_store.insert(
            index,
            GpuPages {
                owner: Rc::downgrade(&lease),
                frames,
                dma,
                file_backed: true,
            },
        );
        Ok(lease)
    }

    /// The index comes from a live strong token held by the render service.
    pub(crate) fn gpu_pages(&self, id: usize) -> Result<&GpuPages> {
        self.gpu_store.live(id)
    }

    /// USERD and GPFIFO fields are naturally aligned. Read only one
    /// complete record from the pinned buffer while all alias users are stopped.
    pub(crate) fn read_gpu_record(
        &mut self,
        id: usize,
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<()> {
        assert!(!self.runs.must_wait());
        let frames = &self.gpu_store.live(id)?.frames;
        let at = usize::try_from(offset).map_err(|_| EINVAL)?;
        let within = at % PAGE;
        let frame = *frames.get(at / PAGE).ok_or(EINVAL)?;
        if bytes.len() > PAGE - within {
            return Err(EINVAL);
        }
        super::render_barrier();
        self.mmu.read_record(frame as usize, within, bytes);
        super::render_barrier();
        Ok(())
    }

    /// Update exactly the notification bytes, even if the record spans
    /// two pages. A live allocation token protects all the frames.
    pub(crate) fn write_gpu_record(&mut self, id: usize, offset: u64, data: &[u8]) -> Result<()> {
        assert!(!self.runs.must_wait());
        let frames = &self.gpu_store.live(id)?.frames;
        let mut at = usize::try_from(offset).map_err(|_| EINVAL)?;
        if at
            .checked_add(data.len())
            .is_none_or(|end| end > frames.len() * PAGE)
        {
            return Err(EINVAL);
        }
        super::render_barrier();
        let mut remaining = data;
        while !remaining.is_empty() {
            let within = at % PAGE;
            let n = remaining.len().min(PAGE - within);
            self.mmu
                .store_cache(frames[at / PAGE] as usize, within, &remaining[..n]);
            at += n;
            remaining = &remaining[n..];
        }
        super::render_barrier();
        Ok(())
    }

    /// All DMA has completed before the dispatcher hands the BO to KMS.
    /// A framebuffer may point at the prefix of a padded GBM allocation.
    #[cfg(feature = "xavier-kms")]
    pub(crate) fn snapshot_gpu(
        &mut self,
        id: usize,
        output: keruba_linux::drm::Upload<'_>,
    ) -> Result<keruba_linux::drm::Encoding> {
        assert!(!self.runs.must_wait());
        let backing = self.gpu_store.live(id)?;
        super::render_barrier();
        output.paged(|pages, write| self.mmu.snapshot_prime(backing, pages, write))
    }

    /// NvMap cache ioctls supply a CPU address, possibly inside a page.
    /// Require the complete alias range to reference the requested backing
    /// in order, including aliases created before a FROM_VA registration.
    pub(crate) fn check_gpu_alias(
        &self,
        space: &Space,
        id: usize,
        address: u64,
        bytes: u64,
    ) -> Result<()> {
        self.authorize(space);
        let pages = self.gpu_pages(id)?;
        let first = address as usize & !(PAGE - 1);
        let end = (address as usize)
            .checked_add(bytes.max(1) as usize)
            .and_then(|n| n.checked_next_multiple_of(PAGE))
            .ok_or(99)?;
        if !Self::valid(first, end) {
            return Err(99);
        }
        let mut offset = None;
        for (i, va) in (first..end).step_by(PAGE).enumerate() {
            let entry = self.alias(space, va).ok_or(99)?;
            if entry.is_file() != pages.file_backed {
                return Err(14);
            }
            #[cfg(feature = "server-root")]
            if entry.is_text() {
                return Err(14);
            }
            let frame = entry.index() as u32;
            let base = *offset.get_or_insert_with(|| pages.frames.iter().position(|&n| n == frame));
            let expected = pages.frames.get(base.ok_or(14)? + i).ok_or(99)?;
            if *expected != frame {
                return Err(14);
            }
        }
        Ok(())
    }

    pub(crate) fn map_gpu_pages(
        &mut self,
        space: &mut Space,
        range: Range<usize>,
        id: usize,
        offset: u64,
        perm: Perm,
        may_write: bool,
        replace: bool,
    ) -> Result<()> {
        self.authorize(space);
        let Range { start, end } = range;
        if !Self::valid(start, end) {
            return Err(EINVAL);
        }
        if perm == Perm::Execute || (!may_write && perm == Perm::Write) {
            return Err(EACCES);
        }
        let source = page_range(offset, (end - start) as u64)?;
        if source.end > self.gpu_pages(id)?.frames.len() {
            return Err(EINVAL);
        }
        if !replace && (start..end).step_by(PAGE).any(|va| self.mapped(space, va)) {
            return Err(EEXIST);
        }
        let needed = space.region_cost(start, end)?;
        let available = self.available();
        if needed > available
            && (!replace || needed > available + self.reclaimable(space, start..end))
        {
            return Err(NO_MEMORY);
        }
        if replace {
            self.unmap(space, start, end)
                .expect("checked GPU alias range");
        }
        for (va, page) in (start..end).step_by(PAGE).zip(source) {
            let pages = self.gpu_store.slots[id].as_ref().expect("live GPU backing");
            let frame = pages.frames[page] as usize;
            let entry = if pages.file_backed {
                Entry::gpu_file(frame, perm, may_write)
            } else {
                Entry::gpu(frame, perm, may_write)
            };
            self.attach_alias(space, va, entry);
        }
        Ok(())
    }

    /// The syscall dispatcher calls this after releasing render file, binding
    /// or job references. Mapped CPU pages remain pinned until their aliases
    /// are withdrawn, even when the render allocation has been collected.
    pub(crate) fn reap_gpu_pages(&mut self) {
        for slot in 0..self.gpu_store.slots.len() {
            if let Some(pages) = self.gpu_store.take_unused(slot) {
                if pages.file_backed {
                    for &frame in &pages.frames {
                        self.shared.unpin_gpu_file(frame as usize);
                    }
                } else {
                    self.release_gpu_frames(&pages.frames);
                }
            }
        }
        while self.gpu_store.slots.last().is_some_and(Option::is_none) {
            self.gpu_store.slots.pop();
        }
    }

    fn release_gpu_frames(&mut self, frames: &[u32]) {
        let pinned = self.shared.gpu_frames();
        with_pool(|pool| {
            for &frame in frames {
                let frame = frame as usize;
                if pinned.release(frame) {
                    assert!(pool.release_shared(frame));
                }
            }
        });
    }
}

fn page_range(offset: u64, bytes: u64) -> Result<Range<usize>> {
    let page = PAGE as u64;
    if bytes == 0 || !offset.is_multiple_of(page) || !bytes.is_multiple_of(page) {
        return Err(EINVAL);
    }
    let end = offset.checked_add(bytes).ok_or(EINVAL)?;
    let start = usize::try_from(offset / page).map_err(|_| EINVAL)?;
    let end = usize::try_from(end / page).map_err(|_| EINVAL)?;
    Ok(start..end)
}
