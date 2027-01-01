//! Anonymous aliases backed by the same physical pool as private RAM and heap.
use super::{
    Memory, NO_MEMORY, PAGE, Perm, REGION, Result, SPACES, Space, access::AliasKind,
    platform::dynamic::RegionPages, runtime_shared_frames::SharedFrames, with_pool,
};
use core::ops::Range;

const PAGES: usize = REGION / PAGE;
const FRAME_MASK: u32 = (1 << 28) - 1;
const READ: u32 = 1 << 28;
const WRITE: u32 = 1 << 29;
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

    pub(super) fn index(self) -> usize {
        (self.0 & FRAME_MASK) as usize - 1
    }

    pub(super) fn perm(self) -> Perm {
        match self.0 & !FRAME_MASK {
            0 => Perm::None,
            READ => Perm::Read,
            WRITE => Perm::Write,
            _ => unreachable!("invalid shared permission"),
        }
    }

    pub(super) fn allows(self, perm: Perm) -> bool {
        perm != Perm::Execute
    }
}

/// Futex waiters name a backing lease and byte offset, independent of VA.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SharedWord {
    Anonymous(u64, usize),
}

pub(super) struct Tables {
    entries: [RegionPages<[Entry; PAGES]>; SPACES],
    frames: Option<SharedFrames>,
}

impl Tables {
    pub(super) const EMPTY: Self = Self {
        entries: [const { RegionPages::EMPTY }; SPACES],
        frames: None,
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
        assert!(self.entries.iter().all(RegionPages::empty));
    }
}

impl Memory {
    pub(crate) fn shared_word(&self, s: &Space, address: usize) -> Option<SharedWord> {
        self.authorize(s);
        let entry = self.alias(s, address)?;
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
        Some((entry, AliasKind::Anonymous))
    }

    pub(super) fn attach_alias(&mut self, s: &mut Space, va: usize, entry: Entry) {
        let region = self.ensure_region(s, va);
        let slot = &mut self.shared.entries[s.key.slot][region][va / PAGE % PAGES];
        assert_eq!(*slot, Entry::EMPTY);
        *slot = entry;
        self.shared.frames_mut().retain(entry.index());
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
        if self.shared.frames_mut().release(frame) {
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
