//! RAM metadata grows on demand. Recycled slots keep their last generation
//! and proc uses a disjoint range with preallocated synthetic inode storage.
extern crate alloc;

pub(super) use self::alloc::borrow::Cow;
use self::alloc::vec::Vec;
use super::*;
use core::{
    cmp::Ordering,
    ops::{Index, IndexMut},
};

mod entries;
pub(super) use entries::Entries;
mod file;
pub(super) use file::HeapFile;
mod page_map;
pub(super) use page_map::Pages;
mod tree;
use tree::{Arena, Link, Links, Tree, link, slot};

fn reserve<T>(items: &mut Vec<T>, additional: usize) -> Result<()> {
    if additional <= items.capacity() - items.len() {
        return Ok(());
    }
    #[cfg(test)]
    if tests::fail_reservation() {
        return Err(ENOSPC);
    }
    items
        .try_reserve(additional)
        .or_else(|_| items.try_reserve_exact(additional))
        .map_err(|_| ENOSPC)
}

pub(super) fn zeroed(len: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reserve(&mut bytes, len)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

struct InodeSlot {
    inode: Inode,
    next_free: Link,
    extent_links: Links,
    contents: HeapFile,
}

pub(super) struct Inodes {
    root: Inode,
    proc: [Inode; info::SLOTS],
    regular: Vec<InodeSlot>,
    free: Link,
    extents: Tree,
    bytes_held: usize,
}

impl Inodes {
    pub(super) const EMPTY: Self = Self {
        root: Inode::EMPTY,
        proc: [Inode::EMPTY; info::SLOTS],
        regular: Vec::new(),
        free: None,
        extents: Tree::EMPTY,
        bytes_held: 0,
    };

    pub(super) fn reserve_slot(&mut self) -> Result<(usize, Node)> {
        let (index, generation) = if let Some(index) = slot(self.free) {
            (index, self[index].generation + 1)
        } else {
            reserve(&mut self.regular, 1)?;
            (self.regular.len() + 1, 1)
        };
        Ok((index, Node::new(index, generation)))
    }

    pub(super) fn create(&mut self, index: usize, inode: Inode) {
        if index == self.regular.len() + 1 {
            self.regular.push(InodeSlot {
                inode: Inode::EMPTY,
                next_free: None,
                extent_links: Links::default(),
                contents: HeapFile::EMPTY,
            });
        } else {
            debug_assert_eq!(slot(self.free), Some(index));
            self.free = self.regular[index - 1].next_free.take();
        }
        self.set(index, inode);
    }

    pub(super) fn reclaim(&mut self, index: usize, generation: u32) {
        self.set(
            index,
            Inode {
                generation,
                ..Inode::EMPTY
            },
        );
        self.regular[index - 1].contents = HeapFile::EMPTY;
        if generation < u32::MAX {
            self.regular[index - 1].next_free = self.free;
            self.free = link(index);
        }
    }

    pub(super) fn set(&mut self, index: usize, inode: Inode) {
        let old = self[index].data;
        let new = inode.data;
        let repositioned = old.start != new.start || (old.capacity == 0) != (new.capacity == 0);
        let mut extents = self.extents;
        if repositioned && old.capacity != 0 {
            extents.remove(self, (), index);
        }
        self[index] = inode;
        if repositioned && new.capacity != 0 {
            extents.insert(self, (), index);
        }
        self.extents = extents;
        self.bytes_held = self.bytes_held - old.capacity + new.capacity;
    }

    pub(super) fn contents(&self, index: usize) -> &HeapFile {
        &self.regular[index - 1].contents
    }

    pub(super) fn contents_mut(&mut self, index: usize) -> &mut HeapFile {
        &mut self.regular[index - 1].contents
    }

    pub(super) fn get(&self, index: usize) -> Option<&Inode> {
        match index {
            0 => Some(&self.root),
            i if i >= PROC_INODE_BASE => self.proc.get(i - PROC_INODE_BASE),
            i => self.regular.get(i - 1).map(|slot| &slot.inode),
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Inode> {
        core::iter::once(&self.root)
            .chain(self.regular.iter().map(|slot| &slot.inode))
            .chain(self.proc.iter())
    }

    #[cfg(test)]
    pub(super) fn ordinary_inodes(&self) -> impl Iterator<Item = &Inode> {
        core::iter::once(&self.root).chain(self.regular.iter().map(|slot| &slot.inode))
    }

    pub(super) fn bytes_held(&self) -> usize {
        self.bytes_held
    }

    pub(super) fn last_extent(&self) -> Option<Extent> {
        self.extents.last(self, ()).map(|i| self[i].data)
    }

    pub(super) fn next_extent(&self, from: (usize, usize)) -> Option<usize> {
        self.extents
            .lower_bound(self, (), |i| (self[i].data.start, i).cmp(&from))
    }

    pub(super) fn extents(&self) -> impl Iterator<Item = usize> + '_ {
        let mut from = (0, 0);
        core::iter::from_fn(move || {
            let i = self.next_extent(from)?;
            from = (self[i].data.start, i + 1);
            Some(i)
        })
    }
}

impl Index<usize> for Inodes {
    type Output = Inode;

    fn index(&self, index: usize) -> &Inode {
        self.get(index).expect("valid inode slot")
    }
}

impl IndexMut<usize> for Inodes {
    fn index_mut(&mut self, index: usize) -> &mut Inode {
        match index {
            0 => &mut self.root,
            i if i >= PROC_INODE_BASE => &mut self.proc[i - PROC_INODE_BASE],
            i => &mut self.regular[i - 1].inode,
        }
    }
}

impl Arena for Inodes {
    type Key = ();

    fn links(&self, index: usize, (): ()) -> Links {
        self.regular[index - 1].extent_links
    }

    fn set_links(&mut self, index: usize, (): (), links: Links) {
        self.regular[index - 1].extent_links = links;
    }

    fn compare(&self, a: usize, b: usize, (): ()) -> Ordering {
        (self[a].data.start, a).cmp(&(self[b].data.start, b))
    }
}

#[cfg(test)]
mod tests;
