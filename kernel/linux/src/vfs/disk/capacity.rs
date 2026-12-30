//! Account for pending writeback against the volume's persisted free blocks.
use super::*;

const SECTORS_PER_BLOCK: u32 = BLOCK_SIZE as u32 / 512;
const INLINE_EXTENTS: u32 = 4;
const LEAF_EXTENTS: u32 = (BLOCK_SIZE as u32 - 12) / 12;
const EFBIG: i32 = 27;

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
        // Dot and dot-dot occupy one 12-byte record each. As in the encoder,
        // each block's last record absorbs the slack at the end of the block.
        let mut cursor = 24;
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
                let record = (8 + name.bytes().len()).next_multiple_of(4);
                if cursor % BLOCK_SIZE + record > BLOCK_SIZE {
                    cursor = cursor.next_multiple_of(BLOCK_SIZE);
                }
                cursor += record;
            }
        }
        cursor.div_ceil(BLOCK_SIZE) as u32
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
    pub(in crate::vfs) fn data_blocks(&self, index: usize) -> u32 {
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
            self.data_blocks(index)
        } else {
            backing.sectors / SECTORS_PER_BLOCK
        }
    }

    pub(super) fn available_blocks(&self, mount: &Mount) -> i64 {
        let mut free = i64::from(mount.volume.free_blocks());
        for sectors in mount.deletes.iter().flatten() {
            free += i64::from(sectors / SECTORS_PER_BLOCK);
        }
        for (i, inode) in self.inodes[..MAX_INODES].iter().enumerate() {
            if let Some(b) = inode.backing
                && b.contents
                && inode.metadata.nlink > 0
            {
                free += i64::from(b.sectors / SECTORS_PER_BLOCK) - i64::from(self.data_blocks(i));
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
            if inode.metadata.nlink == 1 || inode.kind() == S_IFDIR {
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
        let Some(backing) = inode.backing.filter(|_| inode.metadata.nlink != 0) else {
            return Ok(end);
        };
        let budget = self.available_blocks(self.disk.as_ref().ok_or(EIO)?)
            + i64::from(self.charged_blocks(index));
        let mut layout = self.regular_layout(index);
        let first = start / BLOCK_SIZE;
        for page in first..end.div_ceil(BLOCK_SIZE) {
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
