//! Shared aliases backed by the same physical pool as private RAM and heap.
#[cfg(keruba_file_alias)]
use super::runtime_file_index::Cache;
#[cfg(feature = "server-root")]
use super::runtime_file_index::TextCache;
pub(super) use super::runtime_shared_entry::Entry;
use super::{
    Memory, NO_MEMORY, PAGE, Perm, REGION, Result, SPACES, Space, access::AliasKind,
    platform::dynamic::RegionPages, runtime_shared_frames::SharedFrames, with_pool,
};
use core::ops::Range;
#[cfg(keruba_file_alias)]
use keruba_linux::vfs::Node;
#[cfg(keruba_file_alias)]
#[path = "runtime_shared_file.rs"]
mod file;
#[cfg(keruba_file_alias)]
pub(crate) use file::Mapping;
#[cfg(feature = "server-root")]
#[path = "runtime_shared_text.rs"]
mod text;
#[cfg(feature = "server-root")]
pub(crate) use text::TextMapping;

const PAGES: usize = REGION / PAGE;
const _: () = assert!(SPACES * super::REGIONS * PAGES <= u32::MAX as usize);

/// Futex waiters name a backing lease and byte offset, independent of VA.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SharedWord {
    Anonymous(u64, usize),
    #[cfg(keruba_file_alias)]
    File(Node, usize),
}

// One directory per space, with demand-allocated leaves. Keep the pointer
// bank in the same firmware-admitted metadata arena as the reservations.
type Directory = RegionPages<[Entry; PAGES]>;
pub(super) type Directories = [Directory; SPACES];

pub(super) struct Tables {
    entries: &'static mut Directories,
    frames: SharedFrames,
    #[cfg(feature = "server-root")]
    text: TextCache,
    #[cfg(keruba_file_alias)]
    file: Cache,
    #[cfg(keruba_file_alias)]
    pending: bool,
}

impl Tables {
    pub(super) fn new(frames: SharedFrames, entries: &'static mut Directories) -> Self {
        Self {
            entries,
            frames,
            #[cfg(feature = "server-root")]
            text: TextCache::EMPTY,
            #[cfg(keruba_file_alias)]
            file: Cache::EMPTY,
            #[cfg(keruba_file_alias)]
            pending: false,
        }
    }

    fn frames(&self) -> &SharedFrames {
        &self.frames
    }

    fn frames_mut(&mut self) -> &mut SharedFrames {
        &mut self.frames
    }

    #[cfg(keruba_gv11b_gr)]
    pub(super) fn gpu_frames(&mut self) -> &mut SharedFrames {
        self.frames_mut()
    }

    /// The cache already owns the inode and one reference to each frame.
    /// Count each GPU lease as a writable alias even after the original
    /// mmap disappears. Final writeback belongs to the normal file reaper.
    #[cfg(keruba_gv11b_gr)]
    pub(super) fn pin_gpu_file(&mut self, frame: usize) {
        let index = self.file.by_frame(frame).expect("live imported page");
        self.frames_mut().retain(frame);
        let page = self.file.page_mut(index);
        page.writers += 1;
        page.may_be_dirty = true;
    }

    #[cfg(keruba_gv11b_gr)]
    pub(super) fn unpin_gpu_file(&mut self, frame: usize) {
        let index = self.file.by_frame(frame).expect("pinned imported page");
        self.file.page_mut(index).writers -= 1;
        assert!(!self.frames_mut().release(frame));
        self.pending |= self.frames().users(frame) == 1;
    }

    pub(super) fn claim_region(&mut self, slot: usize, region: usize) {
        self.entries[slot].claim(region, [Entry::EMPTY; PAGES]);
    }

    pub(super) fn release_region(&mut self, slot: usize, region: usize) {
        assert!(
            self.entries[slot][region]
                .iter()
                .all(|&e| e == Entry::EMPTY)
        );
        self.entries[slot].release(region);
    }

    pub(super) fn assert_drained(&self) {
        assert_eq!(self.frames().used(), 0);
        #[cfg(feature = "server-root")]
        assert!(self.text.empty());
        #[cfg(keruba_file_alias)]
        assert!(self.file.empty());
        assert!(self.entries.iter().all(RegionPages::empty));
    }
}

impl Memory {
    pub(crate) fn shared_word(&self, s: &Space, address: usize) -> Option<SharedWord> {
        self.authorize(s);
        let entry = self.alias(s, address)?;
        #[cfg(feature = "server-root")]
        if entry.is_text() {
            return None;
        }
        #[cfg(keruba_file_alias)]
        if entry.is_file() {
            let page = self.shared.file.page(self.file_page(entry));
            return Some(SharedWord::File(page.file, page.offset + address % PAGE));
        }
        Some(SharedWord::Anonymous(
            self.shared.frames().identity(entry.index()),
            address % PAGE,
        ))
    }

    pub(super) fn alias(&self, s: &Space, address: usize) -> Option<Entry> {
        if !s.has_aliases() {
            return None;
        }
        let region = s.region(address)?;
        let va = address / PAGE * PAGE;
        self.verified_alias(s, region, va).map(|(entry, _)| entry)
    }

    pub(super) fn verified_alias(
        &self,
        s: &Space,
        region: usize,
        va: usize,
    ) -> Option<(Entry, AliasKind)> {
        if !s.has_aliases() {
            return None;
        }
        let entry = self.shared.entries[s.key.slot][region][va / PAGE % PAGES];
        if entry == Entry::EMPTY {
            return None;
        }
        assert!(super::authority::owns_effects(self.live[s.key.slot], s.key));
        assert!(self.shared.frames().users(entry.index()) != 0);
        assert!(entry.allows(entry.perm()));
        self.mmu.verify_alias(s.key.slot, region, va, entry);
        #[cfg(feature = "server-root")]
        if entry.is_text() {
            assert!(self.shared.text.contains(entry.index()));
            return Some((entry, AliasKind::Text));
        }
        #[cfg(keruba_file_alias)]
        if entry.is_file() {
            assert!(self.shared.frames().users(entry.index()) >= 2);
            self.file_page(entry);
            return Some((entry, AliasKind::File));
        }
        Some((entry, AliasKind::Anonymous))
    }

    pub(super) fn attach_alias(&mut self, s: &mut Space, va: usize, entry: Entry) {
        let region = self.ensure_region(s, va);
        let slot = &mut self.shared.entries[s.key.slot][region][va / PAGE % PAGES];
        assert_eq!(*slot, Entry::EMPTY);
        *slot = entry;
        assert!(entry.allows(entry.perm()));
        self.shared.frames_mut().retain(entry.index());
        #[cfg(feature = "server-root")]
        if entry.is_text() {
            s.snapshots += 1;
        }
        #[cfg(keruba_file_alias)]
        if entry.is_file() {
            let index = self.file_page(entry);
            let page = self.shared.file.page_mut(index);
            page.writers += u32::from(entry.writable());
            page.may_be_dirty |= entry.perm() == Perm::Write;
        }
        s.regions[region].count += 1;
        s.shared += 1;
        self.mmu.add_alias(s.key.slot, region, va, entry);
    }

    pub(super) fn remove_alias(&mut self, s: &mut Space, region: usize, va: usize, entry: Entry) {
        self.mmu.remove_alias(s.key.slot, region, va, entry);
        self.shared.entries[s.key.slot][region][va / PAGE % PAGES] = Entry::EMPTY;
        s.shared -= 1;
        let frame = entry.index();
        #[cfg(feature = "server-root")]
        if entry.is_text() {
            s.snapshots -= 1;
            self.release_text(frame);
            self.release_region_page(s, region);
            return;
        }
        // The hardware alias is already gone. Reuse goes through the dirty
        // list so every new user lease initializes the whole frame.
        let released = self.shared.frames_mut().release(frame);
        #[cfg(keruba_file_alias)]
        if entry.is_file() {
            assert!(!released);
            let index = self.file_page(entry);
            self.shared.file.page_mut(index).writers -= u32::from(entry.writable());
            self.shared.pending |= self.shared.frames().users(frame) == 1;
        }
        if released {
            assert!(with_pool(|pool| pool.release_shared(frame)));
        }
        self.release_region_page(s, region);
    }

    pub(super) fn protect_alias(
        &mut self,
        s: &Space,
        region: usize,
        va: usize,
        entry: Entry,
        perm: Perm,
    ) {
        if perm == entry.perm() {
            return;
        }
        assert!(entry.allows(perm));
        #[cfg(keruba_file_alias)]
        if entry.is_file() {
            let index = self.file_page(entry);
            self.shared.file.page_mut(index).may_be_dirty |= perm == Perm::Write;
        }
        let next = entry.with_perm(perm);
        self.mmu.remove_alias(s.key.slot, region, va, entry);
        self.shared.entries[s.key.slot][region][va / PAGE % PAGES] = next;
        self.mmu.add_alias(s.key.slot, region, va, next);
    }

    pub(super) fn reclaimable(&self, s: &Space, range: Range<usize>) -> usize {
        range
            .step_by(PAGE)
            .filter(|&va| {
                if let Some(entry) = self.alias(s, va) {
                    self.shared.frames().users(entry.index()) == 1
                } else {
                    self.lookup(s, va).is_some()
                }
            })
            .count()
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn diagnostic_shared_pages(&self) -> (usize, usize) {
        (self.shared.frames().used(), self.shared.frames().capacity())
    }

    pub(crate) fn map_shared_anonymous(
        &mut self,
        s: &mut Space,
        range: Range<usize>,
        perm: Perm,
        replace: bool,
    ) -> Result<()> {
        self.authorize(s);
        let Range { start, end } = range;
        if !Self::valid(start, end) {
            return Err(22);
        }
        if perm == Perm::Execute {
            return Err(13);
        }
        if !replace && (start..end).step_by(PAGE).any(|va| self.mapped(s, va)) {
            return Err(17);
        }
        let count = (end - start) / PAGE;
        let needed = count + s.region_cost(start, end)?;
        let available = self.available();
        if needed > available && (!replace || needed > available + self.reclaimable(s, start..end))
        {
            return Err(NO_MEMORY);
        }
        let mut identities = self.reserve_ids(count as u64)?;
        if replace {
            self.unmap(s, start, end).expect("checked shared range");
        }
        for va in (start..end).step_by(PAGE) {
            let frame = with_pool(|pool| pool.take_shared()).expect("preflighted shared frame");
            self.shared.frames_mut().occupy(frame, identities.take());
            self.mmu.zero_shared(frame);
            self.attach_alias(s, va, Entry::new(frame, perm));
        }
        Ok(())
    }
}
