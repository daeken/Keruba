//! Account for pending writeback against the volume's persisted free blocks.
use super::*;

const SECTORS_PER_BLOCK: u32 = BLOCK_SIZE as u32 / 512;
const INLINE_EXTENTS: u32 = 4;
const LEAF_EXTENTS: u32 = (BLOCK_SIZE as u32 - 12) / 12;
const EFBIG: i32 = 27;
const EOPNOTSUPP: i32 = 95;

/// Initialized data blocks and the extents describing them.
#[derive(Clone, Copy)]
pub(super) struct Layout {
    blocks: u32,
    extents: u32,
}

impl Layout {
    pub(super) const EMPTY: Self = Self {
        blocks: 0,
        extents: 0,
    };

    pub(super) fn add_extent(&mut self, blocks: u32) {
        self.blocks += blocks;
        self.extents += 1;
    }

    fn dense(blocks: u32) -> Self {
        Self {
            blocks,
            extents: u32::from(blocks != 0),
        }
    }

    fn materialize(&mut self, before: bool, after: bool) {
        self.blocks += 1;
        self.extents = self.extents + 1 - u32::from(before) - u32::from(after);
    }

    fn projected_extents(self, persisted: Self) -> u32 {
        // The writer reuses matching data blocks. Preserve provision for their
        // physical splits and allow one split for growth from an existing map.
        // Additional physical fragmentation is checked by staged writeback.
        let existing =
            persisted.extents + u32::from(persisted.blocks != 0 && self.blocks > persisted.blocks);
        self.extents.max(existing.min(self.blocks))
    }

    fn footprint(self, persisted: Self) -> u32 {
        let extents = self.projected_extents(persisted);
        let leaves = if extents > INLINE_EXTENTS {
            extents.div_ceil(LEAF_EXTENTS)
        } else {
            0
        };
        self.blocks + leaves
    }
}

#[derive(Clone, Copy)]
struct DirectoryEdit<'a> {
    slot: usize,
    parent: Node,
    name: &'a Name,
    replaced: Option<usize>,
}

impl Vfs<'_> {
    fn directory_blocks(&self, node: Node, edit: Option<DirectoryEdit<'_>>) -> u32 {
        let limit = self.disk.as_ref().expect("ext4 mount").volume.dir_limit();
        let mut cursor = dir::Cursor::new(limit);
        cursor.push(1).expect("dot");
        cursor.push(2).expect("dot-dot");
        for (slot, entry) in self.entries[..MAX_DIRENTS].iter().enumerate() {
            let name = if let Some(edit) = edit.filter(|edit| edit.slot == slot) {
                (edit.parent == node).then_some(edit.name)
            } else if edit.is_some_and(|edit| edit.replaced == Some(slot)) {
                None
            } else {
                entry
                    .as_ref()
                    .filter(|entry| {
                        entry.parent == node
                            && self.inodes[usize::from(entry.node.index)].backing.is_some()
                    })
                    .map(|entry| &entry.name)
            };
            if let Some(name) = name {
                cursor.push(name.bytes().len()).expect("checked name");
            }
        }
        cursor.blocks() as u32
    }

    pub(in crate::vfs) fn disk_directory_size(&self, node: Node) -> u64 {
        u64::from(self.directory_blocks(node, None)) * BLOCK_SIZE as u64
    }

    fn regular_layout(&self, index: usize) -> Layout {
        let mut layout = Layout::EMPTY;
        let mut before = false;
        for page in 0..self.inodes[index].data.len.div_ceil(BLOCK_SIZE) {
            let mapped = self.pages.initialized(index, page);
            layout.blocks += u32::from(mapped);
            layout.extents += u32::from(mapped && !before);
            before = mapped;
        }
        layout
    }

    /// Project the footprint of a modified inode. Clean inodes are charged at
    /// their on-disk sector count, which includes physical extent nodes.
    fn estimated_blocks(&self, index: usize) -> u32 {
        let inode = &self.inodes[index];
        let backing = inode.backing.expect("ext4 inode");
        let layout = match inode.kind() {
            S_IFDIR => {
                let node = Node::new(index as u16, inode.generation);
                Layout::dense(self.directory_blocks(node, None))
            }
            S_IFREG => self.regular_layout(index),
            S_IFLNK => Layout::dense(u32::from(inode.data.len >= 60)),
            _ => Layout::EMPTY,
        };
        layout.footprint(backing.layout)
    }

    fn charged_blocks(&self, index: usize) -> u32 {
        let backing = self.inodes[index].backing.expect("ext4 inode");
        if backing.contents {
            self.estimated_blocks(index)
        } else {
            backing.sectors / SECTORS_PER_BLOCK
        }
    }

    // The same inode order is used by the preview and staged writeback.
    // Shrinking existing files can make space for later allocations.
    pub(super) fn allocation_phase(&self, i: usize, b: Backing, edit: Option<Layout>) -> u8 {
        if !b.on_disk {
            return 2;
        }
        if !b.contents && edit.is_none() {
            return 0;
        }
        let blocks = edit.map_or_else(|| self.estimated_blocks(i), |l| l.footprint(b.layout));
        u8::from(blocks > b.sectors / SECTORS_PER_BLOCK)
    }

    fn written_layout(&self, index: usize, pages: core::ops::Range<usize>) -> Layout {
        let mut layout = self.regular_layout(index);
        let first = pages.start;
        for page in pages {
            if !self.pages.initialized(index, page) {
                let before = page > first || (page != 0 && self.pages.initialized(index, page - 1));
                layout.materialize(before, self.pages.initialized(index, page + 1));
            }
        }
        layout
    }

    // The directory deletion can be committed immediately. The open
    // description still owns storage until its last reference goes away.
    // Count only detached RAM copies here. Open on-disk orphans are
    // charged by the volume bitmap until their final close.
    pub(super) fn unlinked_blocks(&self, observe: Option<usize>, edit: Option<Layout>) -> u32 {
        self.inodes[..MAX_INODES]
            .iter()
            .enumerate()
            .filter_map(|(i, inode)| {
                let b = inode.backing?;
                if inode.needs_disk_entry() || inode.kind() != S_IFREG {
                    return None;
                }
                let blocks = match edit.filter(|_| Some(i) == observe) {
                    Some(layout) => layout.footprint(b.layout),
                    None => self.charged_blocks(i),
                };
                Some(blocks)
            })
            .sum()
    }

    /// Predict physical placement after all pending changes. A pair of
    /// counts describes remaining space and the observed inode's footprint.
    fn project(
        &self,
        mount: &Mount,
        observe: Option<usize>,
        write: core::ops::Range<usize>,
    ) -> Result<(u32, u32)> {
        let mut preview = mount.placements.preview(&mount.volume);
        for &(ino, _) in mount.deletes.iter().flatten() {
            preview.remove(ino)?;
        }
        let mut footprint = 0;
        let proposed = observe
            .filter(|_| !write.is_empty())
            .map(|index| self.written_layout(index, write.clone()));
        for phase in 0..3 {
            for (i, inode) in self.inodes[..MAX_INODES].iter().enumerate() {
                let Some(b) = inode.backing else { continue };
                let selected = Some(i) == observe;
                let modified = selected && !write.is_empty();
                if (!b.contents && !modified) || !inode.needs_disk_entry() {
                    continue;
                }
                let edit = proposed.filter(|_| selected);
                if self.allocation_phase(i, b, edit) != phase {
                    continue;
                }
                let pages = match inode.kind() {
                    S_IFDIR => {
                        self.directory_blocks(Node::new(i as u16, inode.generation), None) as usize
                    }
                    S_IFLNK => usize::from(inode.data.len >= 60),
                    S_IFREG => inode.data.len.div_ceil(BLOCK_SIZE).max(if modified {
                        write.end
                    } else {
                        0
                    }),
                    _ => 0,
                };
                let blocks =
                    preview.assign(inode.metadata.ino as u32, b.on_disk, pages, |page| {
                        inode.kind() != S_IFREG
                            || (modified && write.contains(&page))
                            || self.pages.initialized(i, page)
                    })?;
                if selected {
                    footprint = blocks;
                }
            }
        }
        let held = self.unlinked_blocks(observe, proposed);
        let free = preview.free().checked_sub(held).ok_or(ENOSPC)?;
        Ok((free, footprint))
    }

    pub(in crate::vfs) fn data_blocks(&self, index: usize) -> u32 {
        if self.inodes[index].needs_disk_entry()
            && let Some(mount) = &self.disk
            && let Ok((_, footprint)) = self.project(mount, Some(index), 0..0)
        {
            return footprint;
        }
        self.estimated_blocks(index)
    }

    pub(super) fn available_blocks(&self, mount: &Mount) -> i64 {
        self.project(mount, None, 0..0)
            .map_or_else(|_| self.estimated_free(mount), |(free, _)| i64::from(free))
    }

    fn estimated_free(&self, mount: &Mount) -> i64 {
        let mut free =
            i64::from(mount.volume.free_blocks()) - i64::from(self.unlinked_blocks(None, None));
        for (_, sectors) in mount.deletes.iter().flatten() {
            free += i64::from(sectors / SECTORS_PER_BLOCK);
        }
        for (i, inode) in self.inodes[..MAX_INODES].iter().enumerate() {
            if let Some(b) = inode.backing
                && b.contents
                && inode.needs_disk_entry()
            {
                free +=
                    i64::from(b.sectors / SECTORS_PER_BLOCK) - i64::from(self.estimated_blocks(i));
            }
        }
        free
    }

    fn edited_directory_delta(&self, parent: Node, edit: DirectoryEdit<'_>) -> i64 {
        let index = usize::from(parent.index);
        let backing = self.inodes[index].backing.expect("ext4 directory");
        let projected = Layout::dense(self.directory_blocks(parent, Some(edit)));
        i64::from(projected.footprint(backing.layout)) - i64::from(self.charged_blocks(index))
    }

    fn check_space(&self, needed: i64) -> Result<()> {
        if needed > 0 && needed > self.available_blocks(self.disk.as_ref().ok_or(EIO)?) {
            return Err(ENOSPC);
        }
        Ok(())
    }

    pub(in crate::vfs) fn reserve_entry(
        &self,
        parent: Node,
        slot: usize,
        name: &Name,
        new_inode_blocks: u32,
    ) -> Result<()> {
        if !self.on_ext4(parent) {
            return Ok(());
        }
        let edit = DirectoryEdit {
            slot,
            parent,
            name,
            replaced: None,
        };
        self.check_space(self.edited_directory_delta(parent, edit) + i64::from(new_inode_blocks))
    }

    pub(in crate::vfs) fn reserve_rename(
        &self,
        slot: usize,
        from: Node,
        to: Node,
        name: &Name,
        replaced: Option<usize>,
    ) -> Result<()> {
        if !self.on_ext4(from) {
            return Ok(());
        }
        let edit = DirectoryEdit {
            slot,
            parent: to,
            name,
            replaced,
        };
        let mut delta = self.edited_directory_delta(to, edit);
        if from != to {
            delta += self.edited_directory_delta(from, edit);
            let moved = self.entries[slot].expect("rename source").node;
            if self.inode(moved)?.kind() == S_IFDIR {
                // The moved directory's dot-dot is rewritten as well.
                delta += self.edited_directory_delta(moved, edit);
            }
        }
        if let Some(entry) = replaced.and_then(|slot| self.entries[slot]) {
            let index = usize::from(entry.node.index);
            let inode = &self.inodes[index];
            if (inode.metadata.nlink == 1 && (inode.refs == 0 || inode.kind() != S_IFREG))
                || inode.kind() == S_IFDIR
            {
                delta -= i64::from(self.charged_blocks(index));
            }
        }
        self.check_space(delta)
    }

    pub(in crate::vfs) fn disk_write_limit(
        &self,
        index: usize,
        start: usize,
        end: usize,
    ) -> Result<usize> {
        let inode = &self.inodes[index];
        let Some(backing) = inode.backing else {
            return Ok(end);
        };
        let mount = self.disk.as_ref().ok_or(EIO)?;
        let first = start / BLOCK_SIZE;
        let limit = end.div_ceil(BLOCK_SIZE);
        let added = (first..limit)
            .filter(|&p| !self.pages.initialized(index, p))
            .count();
        if added == 0 {
            return Ok(end);
        }
        // A dirty inode can need at most four external extent nodes.
        // Skip the physical walk when even one extent per data page fits.
        let dirty = self.inodes[..MAX_INODES]
            .iter()
            .filter(|x| x.backing.is_some_and(|b| b.contents))
            .count()
            + 1;
        let worst = u64::from(INLINE_EXTENTS) * u64::from(LEAF_EXTENTS);
        if self.pages.blocks(index) / u64::from(SECTORS_PER_BLOCK) + added as u64 <= worst
            && self.estimated_free(mount)
                >= added as i64 + (dirty as i64 * i64::from(INLINE_EXTENTS))
        {
            return Ok(end);
        }
        match self.project(mount, Some(index), first..limit) {
            Ok(_) => return Ok(end),
            Err(error @ (ENOSPC | EFBIG)) => {
                // Restrict a short count to the last whole page that still
                // fits. A write starting within a page needs that page too.
                let (mut lo, mut hi) = (first, limit);
                while hi - lo > 1 {
                    let mid = lo + (hi - lo) / 2;
                    match self.project(mount, Some(index), first..mid) {
                        Ok(_) => lo = mid,
                        Err(ENOSPC | EFBIG) => hi = mid,
                        Err(other) => return Err(other),
                    }
                }
                return if lo > first {
                    Ok(lo * BLOCK_SIZE)
                } else {
                    Err(error)
                };
            }
            Err(EOPNOTSUPP) => {} // Uncached preallocation. Use logical estimates.
            Err(error) => return Err(error),
        }
        let budget = self.estimated_free(mount) + i64::from(self.charged_blocks(index));
        let mut layout = self.regular_layout(index);
        for page in first..limit {
            if self.pages.initialized(index, page) {
                continue;
            }
            // The accepted prefix already materializes the previous page.
            let before = page > first || (page != 0 && self.pages.initialized(index, page - 1));
            let after = self.pages.initialized(index, page + 1);
            layout.materialize(before, after);
            let error = if layout.projected_extents(backing.layout) > INLINE_EXTENTS * LEAF_EXTENTS
            {
                EFBIG
            } else if i64::from(layout.footprint(backing.layout)) > budget {
                ENOSPC
            } else {
                continue;
            };
            let cut = page * BLOCK_SIZE;
            return if cut > start { Ok(cut) } else { Err(error) };
        }
        Ok(end)
    }
}
