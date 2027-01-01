//! RAM metadata grows in independently reclaimable slabs.
//! Proc uses a disjoint range with preallocated synthetic inode storage.
extern crate alloc;

pub(super) use self::alloc::borrow::Cow;
#[cfg(keruba_dynamic_disk)]
pub(super) use self::alloc::vec;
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
mod slabs;
use slabs::Slabs;
mod tree;
use tree::{Arena, Link, Links, Tree, link, slot};

pub(super) fn reserve<T>(items: &mut Vec<T>, additional: usize) -> Result<()> {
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
    extent_links: Links,
    contents: HeapFile,
    children: usize,
    #[cfg(keruba_dynamic_disk)]
    attrs: Option<crate::ext4::Attributes>,
}

pub(super) struct Inodes {
    root: Inode,
    root_children: usize,
    #[cfg(keruba_dynamic_disk)]
    root_attrs: Option<crate::ext4::Attributes>,
    proc: [Inode; info::SLOTS],
    regular: Slabs<InodeSlot>,
    extents: Tree,
    bytes_held: usize,
    #[cfg(keruba_dynamic_disk)]
    disk_bytes_held: usize,
}

impl Inodes {
    pub(super) const EMPTY: Self = Self {
        root: Inode::EMPTY,
        root_children: 0,
        #[cfg(keruba_dynamic_disk)]
        root_attrs: None,
        proc: [Inode::EMPTY; info::SLOTS],
        regular: Slabs::EMPTY,
        extents: Tree::EMPTY,
        bytes_held: 0,
        #[cfg(keruba_dynamic_disk)]
        disk_bytes_held: 0,
    };

    pub(super) fn reserve_slot(&mut self, generation: InodeGeneration) -> Result<(usize, Node)> {
        let index = self.regular.reserve_slot()? + 1;
        if index >= PROC_INODE_BASE {
            return Err(ENOSPC);
        }
        Ok((index, Node::new(index, generation)))
    }

    pub(super) fn create(&mut self, index: usize, inode: Inode) {
        self.regular.insert(
            index - 1,
            InodeSlot {
                inode: Inode::EMPTY,
                extent_links: Links::default(),
                contents: HeapFile::EMPTY,
                children: 0,
                #[cfg(keruba_dynamic_disk)]
                attrs: None,
            },
        );
        self.set(index, inode);
    }

    pub(super) fn reclaim(&mut self, index: usize) {
        assert_eq!(self.child_count(index), 0);
        self.set(index, Inode::EMPTY);
        self.regular.remove(index - 1);
    }

    #[cfg(test)]
    pub(super) fn allocated_slabs(&self) -> usize {
        self.regular.allocated_slabs()
    }

    #[cfg(test)]
    pub(super) fn allocated_slots(&self) -> usize {
        self.regular.allocated_slots()
    }

    pub(super) fn set(&mut self, index: usize, inode: Inode) {
        let old = self[index].data;
        let new = inode.data;
        let repositioned = old.start != new.start || (old.capacity == 0) != (new.capacity == 0);
        let mut extents = self.extents;
        if repositioned && old.capacity != 0 {
            extents.remove(self, (), index);
        }
        #[cfg(keruba_dynamic_disk)]
        {
            if self[index].backing.is_some() {
                self.disk_bytes_held -= old.capacity;
            }
            if inode.backing.is_some() {
                self.disk_bytes_held += new.capacity;
            }
        }
        self[index] = inode;
        if repositioned && new.capacity != 0 {
            extents.insert(self, (), index);
        }
        self.extents = extents;
        self.bytes_held = self.bytes_held - old.capacity + new.capacity;
    }

    pub(super) fn child_count(&self, index: usize) -> usize {
        if index == 0 {
            self.root_children
        } else {
            self.regular[index - 1].children
        }
    }

    fn child_count_mut(&mut self, index: usize) -> &mut usize {
        if index == 0 {
            &mut self.root_children
        } else {
            &mut self.regular[index - 1].children
        }
    }

    pub(super) fn move_child(&mut self, from: Option<Node>, to: Option<Node>) {
        if from == to {
            return;
        }
        if let Some(from) = from {
            let count = self.child_count_mut(from.index);
            *count = count.checked_sub(1).expect("indexed directory child");
        }
        if let Some(to) = to {
            *self.child_count_mut(to.index) += 1;
        }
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

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn indexed(&self) -> impl Iterator<Item = (usize, &Inode)> {
        core::iter::once((0, &self.root))
            .chain(self.regular.indexed().map(|(i, slot)| (i + 1, &slot.inode)))
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn index_bound(&self) -> usize {
        self.regular.index_bound() + 1
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn attrs(&self, index: usize) -> Option<&crate::ext4::Attributes> {
        if index == 0 {
            self.root_attrs.as_ref()
        } else {
            self.regular.get(index - 1)?.attrs.as_ref()
        }
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn attrs_mut(&mut self, index: usize) -> &mut Option<crate::ext4::Attributes> {
        if index == 0 {
            &mut self.root_attrs
        } else {
            &mut self.regular[index - 1].attrs
        }
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn disk_bytes_held(&self) -> usize {
        self.disk_bytes_held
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
#[cfg(all(test, keruba_dynamic_disk))]
pub(super) use tests::fail_after;
