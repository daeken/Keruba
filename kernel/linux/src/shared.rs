//! Shared pages reside in a disjoint, non-executable pool. File aliases
//! share one copy per (inode generation, page offset) until writeback.
//! Anonymous mappings start with fresh zeroed slots and share them across
//! fork. Their final withdrawal scrubs and releases the slot immediately.
//! Kernel access takes place with mutable mapping users stopped.
//! Server also uses the alias table for immutable executable snapshots.
//! These have a separate pool, no write permission and no VFS writeback.
use super::{
    Memory, NO_MEMORY, PAGE, Perm, REGION, REGIONS, Result, SPACES, Space, access::AliasKind,
};
use core::ops::Range;

#[path = "shared_budget.rs"]
mod budget;
#[cfg(keruba_shared)]
#[path = "shared_disk.rs"]
mod disk;
#[cfg(keruba_shared)]
#[path = "shared_disk/writeback.rs"]
mod writeback;
#[cfg(keruba_shared)]
use writeback::FileBacking;
#[cfg(keruba_fixed_server)]
#[path = "text_snapshot.rs"]
mod text;
use keruba_linux::layout::SHARED;
#[cfg(keruba_shared)]
use keruba_linux::{
    layout::SHARED_EXTRA,
    vfs::{Node, Vfs},
};

const BASE_SLOTS: usize = (SHARED.end - SHARED.start) / PAGE;
#[cfg(not(keruba_shared))]
pub(super) const SLOTS: usize = BASE_SLOTS;
#[cfg(keruba_shared)]
pub(super) const SLOTS: usize = BASE_SLOTS + (SHARED_EXTRA.end - SHARED_EXTRA.start) / PAGE;
const PAGES: usize = REGION / PAGE;
// The small profile fits in a 16-bit entry. Server has two disjoint
// file-cache windows plus the immutable text store.
#[cfg(not(keruba_fixed_server))]
type Tag = u16;
#[cfg(keruba_fixed_server)]
type Tag = u32;
const WRITE_ALLOWED: Tag = 1 << (Tag::BITS - 3);
const READ: Tag = WRITE_ALLOWED << 1;
const WRITE: Tag = READ << 1;
const EXEC: Tag = READ | WRITE;
#[cfg(not(keruba_fixed_server))]
const TEXT_SLOTS: usize = 0;
#[cfg(keruba_fixed_server)]
const TEXT_SLOTS: usize =
    (keruba_linux::layout::TEXT.end - keruba_linux::layout::TEXT.start) / PAGE;
const _: () = assert!(SLOTS + TEXT_SLOTS < WRITE_ALLOWED as usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry(Tag);
impl Entry {
    const EMPTY: Self = Self(0);

    fn new(index: usize, perm: Perm, writable: bool) -> Self {
        assert!(index < SLOTS + TEXT_SLOTS);
        let text = index >= SLOTS;
        assert!(!text || !writable);
        let flags = match perm {
            Perm::None => 0,
            Perm::Read => READ,
            Perm::Write if writable => WRITE,
            Perm::Execute if text => EXEC,
            _ => unreachable!(),
        };
        let rights = if writable { WRITE_ALLOWED } else { 0 };
        Self((index + 1) as Tag | flags | rights)
    }

    pub(super) fn index(self) -> usize {
        (self.0 & (WRITE_ALLOWED - 1)) as usize - 1
    }
    pub(super) fn text_index(self) -> Option<usize> {
        self.index().checked_sub(SLOTS)
    }
    pub(super) fn perm(self) -> Perm {
        match self.0 & (READ | WRITE) {
            READ => Perm::Read,
            WRITE => Perm::Write,
            EXEC => Perm::Execute,
            0 => Perm::None,
            _ => unreachable!(),
        }
    }
    fn writable(self) -> bool {
        self.0 & WRITE_ALLOWED != 0
    }
    pub(super) fn allows(self, perm: Perm) -> bool {
        if self.text_index().is_some() {
            super::retirement::permitted(true, perm)
        } else {
            perm != Perm::Execute && (perm != Perm::Write || self.writable())
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Backing {
    Free,
    Anonymous(u64),
    #[cfg(keruba_shared)]
    File(Node),
}

/// Shared futex matching is by backing object and byte, independent
/// of virtual placement. No reference to an alias or cache slot escapes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SharedWord {
    Anonymous(u64, usize),
    #[cfg(keruba_shared)]
    File(Node, usize),
}

#[derive(Clone, Copy)]
struct Page {
    backing: Backing,
    offset: usize,
    users: usize,
    // Count current may-write aliases separately from the sticky
    // writeback reservation, including inherited and PROT_NONE views.
    write_aliases: u32,
    // Stays set across mprotect and partial unmaps until the final scrub.
    // Kernel updates to read-only aliases already came from the file.
    user_writable: bool,
    // An O_RDWR alias may acquire write access with mprotect. Reserve
    // writeback capacity even before the first writable user leaf.
    write_reserved: bool,
}
const _: () = assert!(SPACES * REGIONS * PAGES <= u32::MAX as usize);
impl Page {
    const EMPTY: Self = Self {
        backing: Backing::Free,
        offset: 0,
        users: 0,
        write_aliases: 0,
        user_writable: false,
        write_reserved: false,
    };
}

/// A range can cover thousands of pages. Build its offset-to-slot map
/// once, then share it across read staging and publication. No acquisition
/// or release can race this plan on the serialized mapping path.
struct AliasPlan {
    slots: [u16; SLOTS],
    missing: usize,
    // Reservations on this inode outside the requested interval. An
    // overlapping writable alias never adds another writeback page.
    writers_outside: usize,
}
const FRESH: u16 = 1 << 15;
const _: () = assert!(SLOTS < FRESH as usize);

impl AliasPlan {
    fn empty(count: usize) -> Self {
        Self {
            slots: [0; SLOTS],
            missing: count,
            writers_outside: 0,
        }
    }

    fn at(&self, page: usize) -> Option<usize> {
        let entry = self.slots[page];
        if entry & FRESH == 0 {
            usize::from(entry).checked_sub(1)
        } else {
            None
        }
    }

    fn slot(&self, page: usize) -> usize {
        usize::from(self.slots[page] & !FRESH) - 1
    }

    fn fresh(&self, count: usize) -> impl Iterator<Item = (usize, usize)> + '_ {
        (0..count)
            .filter(|&i| self.at(i).is_none())
            .map(|i| (i, self.slot(i)))
    }
}

pub(super) struct Tables {
    #[cfg(not(keruba_runtime))]
    entries: [[[Entry; PAGES]; REGIONS]; SPACES],
    #[cfg(keruba_runtime)]
    entries: [super::platform::dynamic::RegionPages<[Entry; PAGES]>; SPACES],
    pages: [Page; SLOTS],
    #[cfg(keruba_fixed_server)]
    snapshots: text::Store,
    used: usize,
    // Exclusive upper bound on live slots. Keep small maps cheap.
    upper: usize,
    write_reserved: usize,
    extra: bool,
    pending: bool,
}
impl Tables {
    pub(super) const EMPTY: Self = Self {
        #[cfg(not(keruba_runtime))]
        entries: [[[Entry::EMPTY; PAGES]; REGIONS]; SPACES],
        #[cfg(keruba_runtime)]
        entries: [const { super::platform::dynamic::RegionPages::EMPTY }; SPACES],
        pages: [Page::EMPTY; SLOTS],
        #[cfg(keruba_fixed_server)]
        snapshots: text::Store::EMPTY,
        used: 0,
        upper: 0,
        write_reserved: 0,
        extra: false,
        pending: false,
    };
    fn capacity(&self) -> usize {
        if self.extra { SLOTS } else { BASE_SLOTS }
    }
    #[cfg(keruba_shared)]
    fn live_pages(&self) -> &[Page] {
        &self.pages[..self.upper]
    }
    #[cfg(keruba_shared)]
    fn plan(&self, node: Node, start: usize, end: usize) -> AliasPlan {
        let mut plan = AliasPlan::empty((end - start) / PAGE);
        if self.used != 0 {
            for (slot, page) in self.live_pages().iter().enumerate() {
                if page.backing != Backing::File(node) {
                    continue;
                }
                if (start..end).contains(&page.offset) {
                    let i = (page.offset - start) / PAGE;
                    assert_eq!(plan.slots[i], 0);
                    plan.slots[i] = (slot + 1) as u16;
                    plan.missing -= 1;
                } else if page.write_reserved {
                    plan.writers_outside += 1;
                }
            }
        }
        plan
    }
    // Claim only unoccupied slots, without changing any page or mapping.
    // drain_matching commits one inode at a time. Keep its existing 16 MiB
    // writeback bound even when several files share the larger cache.
    fn assign(&self, plan: &mut AliasPlan, count: usize, writable: bool) -> Result<()> {
        if !budget::admits(
            self.capacity(),
            self.used,
            plan.missing,
            BASE_SLOTS,
            plan.writers_outside,
            count,
            writable,
        ) {
            return Err(NO_MEMORY);
        }
        let mut free = self.pages[..self.capacity()]
            .iter()
            .enumerate()
            .filter(|(_, p)| p.backing == Backing::Free);
        for i in 0..count {
            if plan.at(i).is_none() {
                let (index, _) = free.next().expect("checked free file-cache capacity");
                plan.slots[i] = FRESH | (index + 1) as u16;
            }
        }
        Ok(())
    }
    fn occupy(&mut self, index: usize, backing: Backing, offset: usize) {
        assert!(self.pages[index].backing == Backing::Free);
        self.pages[index] = Page {
            backing,
            offset,
            ..Page::EMPTY
        };
        self.used += 1;
        self.upper = self.upper.max(index + 1);
    }

    fn trim(&mut self) {
        while self.upper > 0 && self.pages[self.upper - 1].backing == Backing::Free {
            self.upper -= 1;
        }
    }

    #[cfg(keruba_runtime)]
    pub(super) fn claim_region(&mut self, slot: usize, i: usize) {
        self.entries[slot].claim(i, [Entry::EMPTY; PAGES]);
    }
    #[cfg(keruba_runtime)]
    pub(super) fn release_region(&mut self, slot: usize, i: usize) {
        assert!(self.entries[slot][i].iter().all(|e| *e == Entry::EMPTY));
        self.entries[slot].release(i);
    }

    pub(super) fn assert_drained(&self) {
        assert_eq!(self.write_reserved, 0);
        assert_eq!(self.upper, 0);
        assert_eq!(self.used, 0);
        #[cfg(keruba_fixed_server)]
        self.snapshots.assert_drained();
        #[cfg(keruba_runtime)]
        assert!(self.entries.iter().all(|row| row.empty()));
        #[cfg(not(keruba_runtime))]
        assert!(
            self.entries
                .iter()
                .flatten()
                .flatten()
                .all(|e| *e == Entry::EMPTY)
        );
        assert!(
            self.pages
                .iter()
                .all(|p| p.backing == Backing::Free && p.users == 0)
        );
    }
}

impl Memory {
    #[cfg(keruba_fixed_server)]
    pub(super) fn enable_extra_shared(&mut self) {
        assert!(self.shared.used == 0 && !self.shared.extra);
        self.shared.extra = true;
    }

    pub(crate) fn shared_word(&self, space: &Space, address: usize) -> Option<SharedWord> {
        self.authorize(space);
        let entry = self.alias(space, address)?;
        let page = self.shared.pages.get(entry.index())?;
        let within = address % PAGE;
        match page.backing {
            #[cfg(keruba_shared)]
            Backing::File(node) => Some(SharedWord::File(node, page.offset.checked_add(within)?)),
            Backing::Anonymous(generation) => {
                debug_assert_eq!(page.offset, 0);
                Some(SharedWord::Anonymous(generation, within))
            }
            Backing::Free => unreachable!("alias without a backing page"),
        }
    }

    pub(super) fn alias(&self, s: &Space, addr: usize) -> Option<Entry> {
        if !s.has_aliases() {
            return None;
        }
        let region = s.region(addr)?;
        let va = addr & !(PAGE - 1);
        self.verified_alias(s, region, va).map(|(entry, _)| entry)
    }

    /// The caller has selected this address's region. Read the alias table
    /// and check the exact leaf before reporting a copy observation.
    pub(super) fn verified_alias(
        &self,
        s: &Space,
        region: usize,
        va: usize,
    ) -> Option<(Entry, AliasKind)> {
        if !s.has_aliases() {
            return None;
        }
        let e = self.shared.entries[s.key.slot][region][va / PAGE % PAGES];
        if e == Entry::EMPTY {
            return None;
        }
        assert!(super::authority::owns_effects(self.live[s.key.slot], s.key));
        let kind = if let Some(_i) = e.text_index() {
            #[cfg(keruba_fixed_server)]
            self.shared.snapshots.assert_live(_i);
            AliasKind::Text
        } else {
            let page = &self.shared.pages[e.index()];
            assert!(page.users > 0);
            match page.backing {
                Backing::Anonymous(_) => AliasKind::Anonymous,
                #[cfg(keruba_shared)]
                Backing::File(_) => AliasKind::File,
                Backing::Free => unreachable!("alias without a backing page"),
            }
        };
        self.mmu.verify_alias(s.key.slot, region, va, e);
        Some((e, kind))
    }

    pub(super) fn attach_alias(&mut self, s: &mut Space, va: usize, e: Entry) {
        let r = self.ensure_region(s, va);
        let target = &mut self.shared.entries[s.key.slot][r][va / PAGE % PAGES];
        assert_eq!(*target, Entry::EMPTY);
        if let Some(_i) = e.text_index() {
            #[cfg(keruba_fixed_server)]
            {
                self.shared.snapshots.retain(_i);
                s.snapshots += 1;
            }
        } else {
            let page = &mut self.shared.pages[e.index()];
            assert!(page.backing != Backing::Free);
            #[cfg(keruba_shared)]
            if matches!(page.backing, Backing::File(_)) && e.writable() && !page.write_reserved {
                page.write_reserved = true;
                self.shared.write_reserved += 1;
                assert!(self.shared.write_reserved <= self.shared.used);
            }
            page.users += 1;
            page.write_aliases += u32::from(e.writable());
            page.user_writable |= e.perm() == Perm::Write;
        }
        *target = e;
        s.regions[r].count += 1;
        s.shared += 1;
        self.mmu.add_alias(s.key.slot, r, va, e);
    }
    pub(super) fn remove_alias(&mut self, s: &mut Space, r: usize, va: usize, e: Entry) {
        self.mmu.remove_alias(s.key.slot, r, va, e);
        self.shared.entries[s.key.slot][r][va / PAGE % PAGES] = Entry::EMPTY;
        s.shared -= 1;
        if let Some(_i) = e.text_index() {
            #[cfg(keruba_fixed_server)]
            {
                s.snapshots -= 1;
                self.shared.snapshots.release(_i, &mut self.mmu);
            }
        } else {
            let page = &mut self.shared.pages[e.index()];
            page.users -= 1;
            page.write_aliases -= u32::from(e.writable());
            debug_assert!(page.write_aliases as usize <= page.users);
            if page.users == 0 {
                if matches!(page.backing, Backing::Anonymous(_)) {
                    // Leaves are gone and this slot cannot be held up by
                    // (or trigger) writeback on an unrelated file.
                    assert!(!page.write_reserved);
                    self.mmu.scrub_cache(e.index());
                    *page = Page::EMPTY;
                    self.shared.used -= 1;
                    self.shared.trim();
                } else {
                    self.shared.pending = true;
                }
            }
        }
        self.release_region_page(s, r);
    }
    pub(super) fn protect_alias(&mut self, s: &Space, r: usize, va: usize, e: Entry, perm: Perm) {
        if perm == e.perm() {
            return;
        }
        let next = Entry::new(e.index(), perm, e.writable());
        if perm == Perm::Write {
            self.shared.pages[e.index()].user_writable = true;
        }
        self.mmu.remove_alias(s.key.slot, r, va, e);
        self.shared.entries[s.key.slot][r][va / PAGE % PAGES] = next;
        self.mmu.add_alias(s.key.slot, r, va, next);
    }

    fn check_alias_space(&self, s: &Space, start: usize, end: usize, replace: bool) -> Result<()> {
        if (end - start) / PAGE > self.shared.capacity() {
            return Err(NO_MEMORY);
        }
        if !replace && (start..end).step_by(PAGE).any(|va| self.mapped(s, va)) {
            return Err(17);
        }
        if s.region_cost(start, end)? > self.available() {
            return Err(NO_MEMORY);
        }
        Ok(())
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn diagnostic_shared_pages(&self) -> (usize, usize) {
        (self.shared.used, self.shared.capacity())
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
        self.check_alias_space(s, start, end, replace)?;
        let count = (end - start) / PAGE;
        let mut plan = AliasPlan::empty(count);
        // Anonymous pages consume shared slots, but never writeback space.
        self.shared.assign(&mut plan, count, false)?;
        let mut identities = self.reserve_ids(count as u64)?;
        for (_, slot) in plan.fresh(count) {
            self.mmu.store_cache(slot, 0, &[0; PAGE]);
        }
        if replace {
            self.unmap(s, start, end).expect("checked shared range");
        }
        for (i, va) in (start..end).step_by(PAGE).enumerate() {
            let index = plan.slot(i);
            self.shared
                .occupy(index, Backing::Anonymous(identities.take()), 0);
            self.attach_alias(s, va, Entry::new(index, perm, true));
        }
        Ok(())
    }
}

#[cfg(keruba_shared)]
impl Memory {
    // All resource checks and fallible I/O precede any MAP_FIXED removal.
    // A replacement may use a page it is simultaneously withdrawing.
    fn check_aliases(&self, s: &Space, map: &Mapping, size: usize) -> Result<AliasPlan> {
        let Mapping {
            range: Range { start, end },
            node,
            offset,
            perm,
            writable,
            replace,
        } = *map;
        self.authorize(s);
        if !Self::valid(start, end) || !offset.is_multiple_of(PAGE) {
            return Err(22);
        }
        if perm == Perm::Execute || (perm == Perm::Write && !writable) {
            return Err(13);
        }
        let stop = offset.checked_add(end - start).ok_or(75)?;
        if stop > size.checked_next_multiple_of(PAGE).ok_or(75)? {
            return Err(95);
        }
        self.check_alias_space(s, start, end, replace)?;
        let mut plan = self.shared.plan(node, offset, stop);
        self.shared
            .assign(&mut plan, (end - start) / PAGE, writable)?;
        Ok(plan)
    }

    /// Resolve the actual page pin, even if the original file descriptor
    /// was closed or sent to another process after mmap.
    pub(crate) fn shared_file_page(
        &self,
        s: &Space,
        va: usize,
    ) -> Option<(Node, usize, Perm, bool)> {
        self.authorize(s);
        let entry = self.alias(s, va)?;
        let page = self.shared.pages.get(entry.index())?;
        let Backing::File(node) = page.backing else {
            return None;
        };
        Some((node, page.offset, entry.perm(), entry.writable()))
    }

    pub(crate) fn has_shared_writer(&self, node: Node) -> bool {
        self.shared
            .live_pages()
            .iter()
            .any(|page| page.backing == Backing::File(node) && page.write_aliases != 0)
    }

    pub(crate) fn map_shared(
        &mut self,
        s: &mut Space,
        fs: &mut Vfs<'_>,
        mut map: Mapping,
    ) -> Result<()> {
        let node = map.node;
        let (file, may_write) = fs.shared_file(node, map.writable)?;
        if map.perm == Perm::Write && map.writable && !may_write {
            return Err(1);
        }
        map.writable = may_write;
        let size = file.len();
        let plan = self.check_aliases(s, &map, size)?;
        fs.retain_pages(node, plan.missing)?;
        let file = fs.regular(node).expect("pinned resident file");
        for (i, slot) in plan.fresh(map.range.len() / PAGE) {
            let off = map.offset + i * PAGE;
            let n = PAGE.min(size - off);
            let mut data = [0; PAGE];
            data[..n].copy_from_slice(&file[off..off + n]);
            self.mmu.store_cache(slot, 0, &data);
        }
        self.install_aliases(s, map, &plan);
        Ok(())
    }

    // All new frames have been populated without publishing a leaf. No
    // fallible operations remain, including on the MAP_FIXED path.
    fn install_aliases(&mut self, s: &mut Space, map: Mapping, plan: &AliasPlan) {
        let Mapping {
            range: Range { start, end },
            node,
            offset,
            perm,
            writable,
            replace,
        } = map;
        if replace {
            self.unmap(s, start, end).expect("checked shared range");
        }
        for (i, va) in (start..end).step_by(PAGE).enumerate() {
            let index = plan.slot(i);
            if plan.at(i).is_none() {
                self.shared
                    .occupy(index, Backing::File(node), offset + i * PAGE);
            }
            self.attach_alias(s, va, Entry::new(index, perm, writable));
        }
    }

    pub(crate) fn flush_shared(&self, fs: &mut Vfs<'_>, node: Node, range: Range<usize>) {
        if !fs.has_shared_pages(node) || fs.on_ext4(node) {
            return;
        }
        for (i, page) in self.shared.live_pages().iter().enumerate() {
            if page.backing == Backing::File(node)
                && page.offset < range.end
                && page.offset + PAGE > range.start
            {
                let mut data = [0; PAGE];
                self.mmu.load_cache(i, &mut data);
                fs.writeback_shared(node, page.offset, &data);
            }
        }
    }

    /// File writes and file growth refresh just the affected bytes. Do not
    /// overwrite dirty mapped bytes in other parts of the same page.
    pub(crate) fn update_shared(&mut self, fs: &Vfs<'_>, node: Node, range: Range<usize>) {
        if !fs.has_shared_pages(node) || range.is_empty() {
            return;
        }
        if fs.on_ext4(node) {
            // ftruncate/fallocate exposing a zero-filled gap, possibly
            // including the old last page's previously invisible tail.
            self.patch_disk_pages(node, range, None);
            return;
        }
        let data = fs.regular(node).expect("mapped regular inode");
        for (i, page) in self.shared.live_pages().iter().enumerate() {
            if page.backing != Backing::File(node) {
                continue;
            }
            let start = range.start.max(page.offset);
            let end = range.end.min(page.offset + PAGE).min(data.len());
            if start < end {
                self.mmu
                    .store_cache(i, start - page.offset, &data[start..end]);
            }
        }
    }

    fn release_idle(&mut self, backing: &mut impl FileBacking) {
        for (i, page) in self.shared.pages[..self.shared.upper]
            .iter_mut()
            .enumerate()
        {
            if let Backing::File(node) = page.backing
                && page.users == 0
            {
                backing.finish_resident_page(node, page.offset, |data| {
                    self.mmu.load_cache(i, data);
                });
                self.mmu.scrub_cache(i);
                self.shared.write_reserved -= usize::from(page.write_reserved);
                *page = Page::EMPTY;
                self.shared.used -= 1;
                backing.release_page(node);
            }
        }
        self.shared.trim();
        self.shared.pending = false;
    }

    pub(crate) fn sync_mapping(
        &self,
        fs: &mut Vfs<'_>,
        s: &Space,
        start: usize,
        end: usize,
    ) -> Result<()> {
        self.authorize(s);
        for addr in (start..end).step_by(PAGE) {
            if let Some(entry) = self.alias(s, addr) {
                if entry.text_index().is_some() {
                    continue;
                }
                let page = self.shared.pages[entry.index()];
                let Backing::File(node) = page.backing else {
                    continue;
                };
                if fs.on_ext4(node) {
                    continue;
                }
                let mut data = [0; PAGE];
                self.mmu.load_cache(entry.index(), &mut data);
                fs.writeback_shared(node, page.offset, &data);
            } else if !self.mapped(s, addr) {
                return Err(NO_MEMORY);
            }
        }
        Ok(())
    }
}

#[cfg(keruba_shared)]
pub(crate) struct Mapping {
    pub range: Range<usize>,
    pub node: Node,
    pub offset: usize,
    pub perm: Perm,
    pub writable: bool,
    pub replace: bool,
}

#[cfg(test)]
#[path = "anonymous_tests.rs"]
mod anonymous_tests;

#[cfg(all(test, keruba_shared))]
#[path = "shared_tests.rs"]
mod tests;
