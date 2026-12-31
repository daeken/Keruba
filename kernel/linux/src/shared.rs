//! Mutable file pages reside in a disjoint, non-executable pool. Each
//! (inode generation, page offset) has one copy visible to every alias.
//! The last withdrawal is followed by writeback, scrub and release.
//! Kernel access takes place with file-mapping users stopped.
//! Server also uses the alias table for immutable executable snapshots.
//! These have a separate pool, no write permission and no VFS writeback.
use super::{
    BAD_ADDRESS, Memory, NO_MEMORY, PAGE, Perm, REGION, REGIONS, Result, SPACES, Space, range,
};
use core::ops::Range;

#[path = "shared_disk.rs"]
mod disk;
#[cfg(feature = "server-root")]
#[path = "text_snapshot.rs"]
mod text;
use keruba_linux::{
    layout::SHARED,
    vfs::{Node, Vfs},
};

pub(super) const SLOTS: usize = (SHARED.end - SHARED.start) / PAGE;
const PAGES: usize = REGION / PAGE;
const WRITE_ALLOWED: u16 = 1 << 13;
const READ: u16 = 1 << 14;
const WRITE: u16 = 1 << 15;
const EXEC: u16 = READ | WRITE;
const TEXT_SLOTS: usize =
    (keruba_linux::layout::TEXT.end - keruba_linux::layout::TEXT.start) / PAGE;
const _: () = assert!(SLOTS + TEXT_SLOTS < WRITE_ALLOWED as usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry(u16);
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
        Self((index + 1) as u16 | flags | rights)
    }

    pub(super) fn index(self) -> usize {
        usize::from(self.0 & (WRITE_ALLOWED - 1)) - 1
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

#[derive(Clone, Copy)]
struct Page {
    node: Option<Node>,
    offset: usize,
    users: usize,
    // Stays set across mprotect and partial unmaps until the final scrub.
    // Kernel updates to read-only aliases already came from the file.
    user_writable: bool,
}
impl Page {
    const EMPTY: Self = Self {
        node: None,
        offset: 0,
        users: 0,
        user_writable: false,
    };
}

/// A range can cover thousands of pages. Build its offset-to-slot map
/// once, then share it across read staging and publication. No acquisition
/// or release can race this plan on the serialized mapping path.
struct AliasPlan {
    existing: [u16; SLOTS],
    missing: usize,
}
impl AliasPlan {
    fn at(&self, page: usize) -> Option<usize> {
        usize::from(self.existing[page]).checked_sub(1)
    }
}
const _: () = assert!(SLOTS <= u16::MAX as usize);

pub(super) struct Tables {
    entries: [[[Entry; PAGES]; REGIONS]; SPACES],
    pages: [Page; SLOTS],
    #[cfg(feature = "server-root")]
    snapshots: text::Store,
    used: usize,
    pending: bool,
}
impl Tables {
    pub(super) const EMPTY: Self = Self {
        entries: [[[Entry::EMPTY; PAGES]; REGIONS]; SPACES],
        pages: [Page::EMPTY; SLOTS],
        #[cfg(feature = "server-root")]
        snapshots: text::Store::EMPTY,
        used: 0,
        pending: false,
    };
    fn plan(&self, node: Node, start: usize, end: usize) -> AliasPlan {
        let mut plan = AliasPlan {
            existing: [0; SLOTS],
            missing: (end - start) / PAGE,
        };
        if self.used != 0 {
            for (slot, page) in self.pages.iter().enumerate() {
                if page.node == Some(node) && (start..end).contains(&page.offset) {
                    let i = (page.offset - start) / PAGE;
                    assert_eq!(plan.existing[i], 0);
                    plan.existing[i] = (slot + 1) as u16;
                    plan.missing -= 1;
                }
            }
        }
        plan
    }
    pub(super) fn assert_drained(&self) {
        assert_eq!(self.used, 0);
        #[cfg(feature = "server-root")]
        self.snapshots.assert_drained();
        assert!(
            self.entries
                .iter()
                .flatten()
                .flatten()
                .all(|e| *e == Entry::EMPTY)
        );
        assert!(self.pages.iter().all(|p| p.node.is_none() && p.users == 0));
    }
}

impl Memory {
    pub(super) fn alias(&self, s: &Space, addr: usize) -> Option<Entry> {
        if s.shared == 0 {
            return None;
        }
        let r = s.region(addr)?;
        let va = addr & !(PAGE - 1);
        let e = self.shared.entries[s.key.slot][r][va / PAGE % PAGES];
        if e == Entry::EMPTY {
            return None;
        }
        assert!(super::authority::owns_effects(self.live[s.key.slot], s.key));
        if let Some(_i) = e.text_index() {
            #[cfg(feature = "server-root")]
            self.shared.snapshots.assert_live(_i);
        } else {
            let page = self.shared.pages[e.index()];
            assert!(page.node.is_some() && page.users > 0);
        }
        self.mmu.verify_alias(s.key.slot, r, va, e);
        Some(e)
    }

    // Use the checked page plan for mixed private/shared buffers. Private
    // pages still require the exact private lease and space generation.
    pub(super) fn check_mixed(
        &self,
        s: &Space,
        addr: usize,
        len: usize,
        write: bool,
    ) -> Result<()> {
        let mut walk = match range::plan(addr, len) {
            range::Plan::Empty => return Ok(()),
            range::Plan::Invalid => return Err(BAD_ADDRESS),
            range::Plan::Pages(start) => start,
        };
        if !self.mmu.active(s.key.slot) {
            return Err(BAD_ADDRESS);
        }
        while let Some((va, next)) = range::next_page(walk) {
            let allowed = match self.alias(s, va) {
                Some(entry) => {
                    entry.perm() == Perm::Write
                        || (!write && matches!(entry.perm(), Perm::Read | Perm::Execute))
                }
                None => self
                    .lookup(s, va)
                    .is_some_and(|e| e.va == va && self.allowed(s.key, e, write)),
            };
            if !allowed {
                return Err(BAD_ADDRESS);
            }
            walk = next;
        }
        Ok(())
    }

    pub(super) fn attach_alias(&mut self, s: &mut Space, va: usize, e: Entry) {
        let r = self.ensure_region(s, va);
        let target = &mut self.shared.entries[s.key.slot][r][va / PAGE % PAGES];
        assert_eq!(*target, Entry::EMPTY);
        if let Some(_i) = e.text_index() {
            #[cfg(feature = "server-root")]
            {
                self.shared.snapshots.retain(_i);
                s.snapshots += 1;
            }
        } else {
            let page = &mut self.shared.pages[e.index()];
            page.users += 1;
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
            #[cfg(feature = "server-root")]
            {
                s.snapshots -= 1;
                self.shared.snapshots.release(_i, &mut self.mmu);
            }
        } else {
            let page = &mut self.shared.pages[e.index()];
            page.users -= 1;
            if page.users == 0 {
                self.shared.pending = true;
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
        if (end - start) / PAGE > SLOTS {
            return Err(NO_MEMORY);
        }
        if !replace && (start..end).step_by(PAGE).any(|va| self.mapped(s, va)) {
            return Err(17);
        }
        let needed = (start & !(REGION - 1)..end)
            .step_by(REGION)
            .filter(|&va| s.region(va).is_none())
            .count();
        if needed > s.regions.iter().filter(|r| r.base == super::EMPTY).count() {
            return Err(NO_MEMORY);
        }
        let plan = self.shared.plan(node, offset, stop);
        if plan.missing > SLOTS - self.shared.used {
            return Err(NO_MEMORY);
        }
        Ok(plan)
    }

    pub(crate) fn map_shared(
        &mut self,
        s: &mut Space,
        fs: &mut Vfs<'_>,
        map: Mapping,
    ) -> Result<()> {
        let node = map.node;
        let size = fs.shared_file(node, map.writable)?.len();
        let plan = self.check_aliases(s, &map, size)?;
        fs.pin_shared(node, plan.missing)?;
        let file = fs.regular(node).expect("pinned tmpfs file");
        self.install_aliases(s, map, &plan, |off, dst| {
            let n = PAGE.min(size - off);
            dst[..n].copy_from_slice(&file[off..off + n]);
        });
        Ok(())
    }

    fn install_aliases(
        &mut self,
        s: &mut Space,
        map: Mapping,
        plan: &AliasPlan,
        mut fill: impl FnMut(usize, &mut [u8; PAGE]),
    ) {
        let Mapping {
            range: Range { start, end },
            node,
            offset,
            perm,
            writable,
            replace,
        } = map;
        let stop = offset + (end - start);
        if replace {
            self.unmap(s, start, end).expect("checked shared range");
        }
        let mut next = 0;
        for off in (offset..stop).step_by(PAGE) {
            let index = match plan.at((off - offset) / PAGE) {
                Some(i) => i,
                None => {
                    while self.shared.pages[next].node.is_some() {
                        next += 1;
                    }
                    let mut data = [0; PAGE];
                    fill(off, &mut data);
                    self.mmu.store_cache(next, 0, &data);
                    self.shared.pages[next] = Page {
                        node: Some(node),
                        offset: off,
                        users: 0,
                        user_writable: false,
                    };
                    self.shared.used += 1;
                    next
                }
            };
            self.attach_alias(s, start + off - offset, Entry::new(index, perm, writable));
        }
    }

    pub(crate) fn flush_shared(&self, fs: &mut Vfs<'_>, node: Node, range: Range<usize>) {
        if !fs.has_shared_pages(node) || fs.on_ext4(node) {
            return;
        }
        for (i, page) in self.shared.pages.iter().enumerate() {
            if page.node == Some(node)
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
        for (i, page) in self.shared.pages.iter().enumerate() {
            if page.node != Some(node) {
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

    pub(crate) fn reap_shared(
        &mut self,
        fs: &mut Vfs<'_>,
        disk: &mut crate::disk::Disk<'_>,
    ) -> Result<()> {
        if self.shared.pending {
            // A failed writeback must leave pages and inode pins intact.
            // A later sync or retirement can retry without user aliases.
            self.drain_unmapped(fs, disk)?;
            self.release_idle(fs);
        }
        Ok(())
    }

    fn release_idle(&mut self, fs: &mut Vfs<'_>) {
        for (i, page) in self.shared.pages.iter_mut().enumerate() {
            if let Some(node) = page.node
                && page.users == 0
            {
                if !fs.on_ext4(node) {
                    let mut data = [0; PAGE];
                    self.mmu.load_cache(i, &mut data);
                    fs.writeback_shared(node, page.offset, &data);
                }
                self.mmu.scrub_cache(i);
                *page = Page::EMPTY;
                self.shared.used -= 1;
                fs.unpin_shared(node);
            }
        }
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
                if fs.on_ext4(page.node.unwrap()) {
                    continue;
                }
                let mut data = [0; PAGE];
                self.mmu.load_cache(entry.index(), &mut data);
                fs.writeback_shared(page.node.unwrap(), page.offset, &data);
            } else if !self.mapped(s, addr) {
                return Err(NO_MEMORY);
            }
        }
        Ok(())
    }
}

pub(crate) struct Mapping {
    pub range: Range<usize>,
    pub node: Node,
    pub offset: usize,
    pub perm: Perm,
    pub writable: bool,
    pub replace: bool,
}

#[cfg(test)]
#[path = "shared_tests.rs"]
mod tests;
