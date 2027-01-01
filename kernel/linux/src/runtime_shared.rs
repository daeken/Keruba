//! Shared aliases backed by the same physical pool as private RAM and heap.
#[cfg(keruba_file_alias)]
use super::runtime_file_index::Cache;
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

const PAGES: usize = REGION / PAGE;
const FRAME_MASK: u32 = (1 << 28) - 1;
const READ: u32 = 1 << 28;
const WRITE: u32 = 1 << 29;
#[cfg(keruba_file_alias)]
const FILE: u32 = 1 << 30;
#[cfg(keruba_file_alias)]
const MAY_WRITE: u32 = 1 << 31;
const _: () = assert!(SPACES * super::REGIONS * PAGES <= u32::MAX as usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry(u32);

impl Entry {
    const EMPTY: Self = Self(0);

    fn new(frame: usize, perm: Perm) -> Self {
        assert!(frame < FRAME_MASK as usize);
        let tag = match perm {
            Perm::None => 0,
            Perm::Read => READ,
            Perm::Write => WRITE,
            Perm::Execute => unreachable!("executable anonymous alias"),
        };
        Self((frame as u32 + 1) | tag)
    }

    #[cfg(keruba_file_alias)]
    fn file(frame: usize, perm: Perm, writable: bool) -> Self {
        Self(Self::new(frame, perm).0 | FILE | (u32::from(writable) * MAY_WRITE))
    }

    #[cfg(keruba_file_alias)]
    fn is_file(self) -> bool {
        self.0 & FILE != 0
    }

    #[cfg(keruba_file_alias)]
    fn writable(self) -> bool {
        self.0 & MAY_WRITE != 0
    }

    pub(super) fn index(self) -> usize {
        (self.0 & FRAME_MASK) as usize - 1
    }

    pub(super) fn perm(self) -> Perm {
        match self.0 & (READ | WRITE) {
            0 => Perm::None,
            READ => Perm::Read,
            WRITE => Perm::Write,
            _ => unreachable!("invalid shared permission"),
        }
    }

    pub(super) fn allows(self, perm: Perm) -> bool {
        #[cfg(keruba_file_alias)]
        if self.is_file() && perm == Perm::Write {
            return self.writable();
        }
        perm != Perm::Execute
    }
}

/// Futex waiters name a backing lease and byte offset, independent of VA.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SharedWord {
    Anonymous(u64, usize),
    #[cfg(keruba_file_alias)]
    File(Node, usize),
}

pub(super) struct Tables {
    entries: [RegionPages<[Entry; PAGES]>; SPACES],
    frames: Option<SharedFrames>,
    #[cfg(keruba_file_alias)]
    file: Cache,
    #[cfg(keruba_file_alias)]
    pending: bool,
}

impl Tables {
    pub(super) const EMPTY: Self = Self {
        entries: [const { RegionPages::EMPTY }; SPACES],
        frames: None,
        #[cfg(keruba_file_alias)]
        file: Cache::EMPTY,
        #[cfg(keruba_file_alias)]
        pending: false,
    };

    pub(super) fn install_frames(&mut self, frames: SharedFrames) {
        assert!(self.frames.replace(frames).is_none());
    }

    fn frames(&self) -> &SharedFrames {
        self.frames.as_ref().expect("shared frames initialized")
    }

    fn frames_mut(&mut self) -> &mut SharedFrames {
        self.frames.as_mut().expect("shared frames initialized")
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
        #[cfg(keruba_file_alias)]
        assert!(self.file.empty());
        assert!(self.entries.iter().all(RegionPages::empty));
    }
}

impl Memory {
    pub(crate) fn shared_word(&self, s: &Space, address: usize) -> Option<SharedWord> {
        self.authorize(s);
        let entry = self.alias(s, address)?;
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
        self.mmu.verify_alias(s.key.slot, region, va, entry);
        #[cfg(keruba_file_alias)]
        if entry.is_file() {
            assert!(self.shared.frames().users(entry.index()) >= 2);
            assert!(entry.allows(entry.perm()));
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
        self.shared.frames_mut().retain(entry.index());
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
        let next = Entry::new(entry.index(), perm);
        #[cfg(keruba_file_alias)]
        let next = if entry.is_file() {
            assert!(entry.allows(perm));
            let index = self.file_page(entry);
            self.shared.file.page_mut(index).may_be_dirty |= perm == Perm::Write;
            Entry::file(entry.index(), perm, entry.writable())
        } else {
            next
        };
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
