//! Immutable snapshots for private executable file mappings. A node and
//! offset only narrow the search. Byte equality, including zero padding,
//! is mandatory. Nothing here holds a mutable file-cache alias or assumes
//! that the file or its directory entry stays unchanged after mmap.
use super::super::{EMPTY, Mmu, NO_MEMORY, REGION};
use super::{Entry, Memory, Node, PAGE, Perm, Range, Result, SLOTS, Space, TEXT_SLOTS};

const BUCKETS: usize = 1024;

// Each chain link is index + 1. Zero is the end of the chain.
#[derive(Clone, Copy)]
struct Frame {
    node: Option<Node>,
    offset: usize,
    references: usize,
    next: u16,
}

impl Frame {
    const FREE: Self = Self {
        node: None,
        offset: 0,
        references: 0,
        next: 0,
    };
}

pub(super) struct Store {
    frames: [Frame; TEXT_SLOTS],
    buckets: [u16; BUCKETS],
    pub(super) used: usize,
    cursor: usize,
}

impl Store {
    pub(super) const EMPTY: Self = Self {
        frames: [Frame::FREE; TEXT_SLOTS],
        buckets: [0; BUCKETS],
        used: 0,
        cursor: 0,
    };

    pub(super) fn assert_drained(&self) {
        assert_eq!(self.used, 0);
        assert!(self.buckets.iter().all(|&link| link == 0));
        assert!(
            self.frames
                .iter()
                .all(|f| f.node.is_none() && f.references == 0)
        );
    }

    pub(super) fn assert_live(&self, i: usize) {
        let f = self.frames[i];
        assert!(f.node.is_some() && f.references != 0);
    }

    pub(super) fn retain(&mut self, i: usize) {
        self.assert_live(i);
        self.frames[i].references += 1;
    }

    fn bucket(offset: usize) -> usize {
        (offset / PAGE) % BUCKETS
    }

    // Pin before removing an overlapping mapping. If the new mapping
    // replaces the last old reference, the bytes still cannot disappear.
    fn pin(&mut self, mmu: &mut Mmu, node: Node, offset: usize, data: &[u8]) -> Option<usize> {
        let bucket = Self::bucket(offset);
        let mut link = self.buckets[bucket];
        while link != 0 {
            let i = usize::from(link - 1);
            let f = self.frames[i];
            if f.node == Some(node) && f.offset == offset && mmu.same_text(i, data) {
                self.retain(i);
                return Some(i);
            }
            link = f.next;
        }
        if self.used == TEXT_SLOTS {
            return None;
        }
        let i = (self.cursor..TEXT_SLOTS)
            .chain(0..self.cursor)
            .find(|&i| self.frames[i].node.is_none())
            .expect("unused snapshot slot");
        mmu.fill_text(i, data);
        self.frames[i] = Frame {
            node: Some(node),
            offset,
            references: 1,
            next: self.buckets[bucket],
        };
        self.buckets[bucket] = (i + 1) as u16;
        self.cursor = (i + 1) % TEXT_SLOTS;
        self.used += 1;
        Some(i)
    }

    pub(super) fn release(&mut self, i: usize, mmu: &mut Mmu) {
        self.assert_live(i);
        self.frames[i].references -= 1;
        if self.frames[i].references != 0 {
            return;
        }
        let slot = self.frames[i];
        let mut link = &mut self.buckets[Self::bucket(slot.offset)];
        while usize::from(*link) != i + 1 {
            assert_ne!(*link, 0);
            link = &mut self.frames[usize::from(*link - 1)].next;
        }
        *link = slot.next;
        // All installed aliases are withdrawn before the final release.
        mmu.clear_text(i);
        self.frames[i] = Frame::FREE;
        self.used -= 1;
    }
}

impl Memory {
    /// False lets the caller take the ordinary private path. The dynamic
    /// loader may request a span longer than the file. Share the populated
    /// prefix and keep the usual SIGBUS reservations for whole tail pages.
    pub(crate) fn map_text(
        &mut self,
        s: &mut Space,
        range: Range<usize>,
        node: Node,
        offset: usize,
        data: &[u8],
        replace: bool,
    ) -> Result<bool> {
        self.authorize(s);
        let Range { start, end } = range;
        if !Self::valid(start, end) || !offset.is_multiple_of(PAGE) || data.len() > end - start {
            return Err(22);
        }
        let count = data.len().div_ceil(PAGE);
        if count == 0 || count > TEXT_SLOTS {
            return Ok(false);
        }
        offset.checked_add(data.len()).ok_or(75)?;
        if !replace && (start..end).step_by(PAGE).any(|va| self.mapped(s, va)) {
            return Err(17);
        }
        let regions = (start & !(REGION - 1)..end)
            .step_by(REGION)
            .filter(|&va| s.region(va).is_none())
            .count();
        if regions > s.regions.iter().filter(|r| r.base == EMPTY).count() {
            return Err(NO_MEMORY);
        }

        // Acquire the immutable prefix before installing any alias. A
        // loader often maps an entire library, then replaces a short data
        // segment. The next process can still reuse the resident text even
        // if there is no free snapshot frame for that discarded tail.
        let mut pins = [0u16; TEXT_SLOTS];
        let before = self.shared.snapshots.used;
        let mut pinned = 0;
        for (page, bytes) in data.chunks(PAGE).enumerate() {
            let store = &mut self.shared.snapshots;
            let Some(i) = store.pin(&mut self.mmu, node, offset + page * PAGE, bytes) else {
                break;
            };
            pins[page] = i as u16;
            pinned += 1;
        }
        let split = start + pinned * PAGE;
        if pinned < count {
            // Only split a mapping if we reused some existing text.
            // A new prefix alone would just fill the store with one user.
            // Map the private suffix first. Its capacity and identity
            // checks precede any withdrawal, including for MAP_FIXED.
            let result = if self.shared.snapshots.used - before == pinned {
                Ok(false)
            } else {
                let rest = &data[pinned * PAGE..];
                self.map_private(s, split..end, Perm::Execute, rest.len(), replace, |off| {
                    &rest[off..rest.len().min(off + PAGE)]
                })
                .map(|()| true)
            };
            if result != Ok(true) {
                for &pin in &pins[..pinned] {
                    self.shared
                        .snapshots
                        .release(usize::from(pin), &mut self.mmu);
                }
                return result;
            }
        }
        if replace {
            // A mixed mapping has already replaced the suffix, including
            // the EOF reservations. The preflight covers the whole range.
            let stop = if pinned == count { end } else { split };
            self.unmap(s, start, stop)
                .expect("preflighted text replacement");
        }
        for (page, &pin) in pins[..pinned].iter().enumerate() {
            let i = usize::from(pin);
            let entry = Entry::new(SLOTS + i, Perm::Execute, false);
            self.attach_alias(s, start + page * PAGE, entry);
            self.shared.snapshots.release(i, &mut self.mmu);
        }
        if pinned == count {
            for va in (split..end).step_by(PAGE) {
                self.reserve_unbacked(s, va, Perm::Execute, true);
            }
        }
        Ok(true)
    }
}
