//! A single ext4 mount shares the VFS inode and pathname caches with RAM.
//! No device references survive a syscall. Only the kernel's serialized
//! disk owner supplies the device and scratch blocks, including for sync.
use super::*;
use crate::ext4::{self, BLOCK_SIZE, Block, Device, FIRST_INO, Metadata, ROOT_INO, Volume};

mod batch;
mod capacity;
mod devices;
mod dir;
mod import;
mod record;
mod space;
pub use space::FsStats;
#[cfg(test)]
mod tests;
mod writeback;
pub use batch::STAGE_BLOCKS;

const EIO: i32 = 5;
const EXDEV: i32 = 18;
const INO_SLOTS: usize = ext4::MAX_INODES as usize + 1;
pub const VDA_MAJOR: u32 = 254;

#[derive(Clone, Copy)]
pub(super) struct Backing {
    on_disk: bool,
    pub(super) dirty: bool,
    pub(super) contents: bool,
    pub(super) sectors: u32,
    layout: capacity::Layout,
}

impl Backing {
    pub(super) const NEW: Self = Self {
        on_disk: false,
        dirty: true,
        contents: true,
        sectors: 0,
        layout: capacity::Layout::EMPTY,
    };

    fn persisted(sectors: u32, layout: capacity::Layout) -> Self {
        Self {
            on_disk: true,
            dirty: false,
            contents: false,
            sectors,
            layout,
        }
    }
}

pub(super) struct Mount {
    root: Node,
    covered: Inode,
    volume: Volume,
    readonly: bool,
    failed: bool,
    // Inode 0 is unused. A zero-length file can also be pending deletion.
    deletes: [Option<u32>; INO_SLOTS],
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Space {
    pub blocks: u32,
    pub free_blocks: u32,
    pub reserved_blocks: u32,
    pub inodes: u32,
    pub free_inodes: u32,
    pub readonly: bool,
}

impl Vfs<'_> {
    pub fn ext4_root(&self) -> Option<Node> {
        self.disk.as_ref().map(|m| m.root)
    }

    pub fn on_ext4(&self, node: Node) -> bool {
        self.inode(node).is_ok_and(|i| i.backing.is_some())
    }

    pub fn readonly_ext4(&self, node: Node) -> bool {
        self.disk.as_ref().is_some_and(|m| m.readonly || m.failed) && self.on_ext4(node)
    }

    pub(super) fn same_mount(&self, from: Node, to: Node) -> Result<()> {
        if self.on_ext4(from) != self.on_ext4(to) {
            return Err(EXDEV);
        }
        Ok(())
    }

    pub(super) fn check_removal(&self, e: DirectoryEntry) -> Result<()> {
        if self.ext4_root() == Some(e.node) || self.on_ext4(e.parent) != self.on_ext4(e.node) {
            return Err(EBUSY);
        }
        Ok(())
    }

    fn by_number(&self, ino: u32) -> Option<Node> {
        self.inodes[..MAX_INODES]
            .iter()
            .enumerate()
            .find_map(|(i, x)| {
                (x.backing.is_some() && x.metadata.ino == u64::from(ino))
                    .then(|| Node::new(i as u16, x.generation))
            })
    }

    pub(super) fn reserve_inode(
        &self,
        parent: Node,
        slot: usize,
        name: &Name,
        kind: u32,
        len: usize,
    ) -> Result<Option<u32>> {
        if !self.on_ext4(parent) {
            return Ok(None);
        }
        let mount = self.disk.as_ref().ok_or(EIO)?;
        let blocks = match kind {
            S_IFDIR => 1,
            S_IFLNK if len < 60 => 0,
            S_IFREG | S_IFLNK => len.div_ceil(BLOCK_SIZE),
            _ => return Err(95),
        };
        self.reserve_entry(parent, slot, name, blocks as u32)?;
        // An unlinked but open file must keep its number until last close.
        // A reclaimed inode number is reusable in the very same writeback.
        (FIRST_INO..=mount.volume.inodes())
            .find(|&ino| {
                (mount.deletes[ino as usize].is_some() || !mount.volume.inode_allocated(ino))
                    && self.by_number(ino).is_none()
            })
            .map(Some)
            .ok_or(ENOSPC)
    }

    pub(super) fn removed_link(&mut self, i: usize) {
        let inode = &mut self.inodes[i];
        let Some(backing) = &mut inode.backing else {
            return;
        };
        if inode.metadata.nlink == 0 {
            if backing.on_disk {
                self.disk.as_mut().expect("mounted inode").deletes[inode.metadata.ino as usize] =
                    Some(backing.sectors);
                backing.on_disk = false;
            }
        } else {
            backing.dirty = true;
        }
    }

    fn disk_children(&self, parent: Node) -> impl Iterator<Item = (u32, u32, &[u8])> {
        self.entries[..MAX_DIRENTS]
            .iter()
            .flatten()
            .filter_map(move |e| {
                if e.parent != parent {
                    return None;
                }
                let inode = &self.inodes[usize::from(e.node.index)];
                inode.backing?;
                Some((inode.metadata.ino as u32, inode.kind(), e.name.bytes()))
            })
    }

    pub fn ext4_space(&self) -> Option<Space> {
        let mount = self.disk.as_ref()?;
        let vol = &mount.volume;
        let used = self.inodes[..MAX_INODES]
            .iter()
            .filter(|i| i.backing.is_some() && i.metadata.ino >= u64::from(FIRST_INO))
            .count() as u32;
        Some(Space {
            blocks: vol.blocks(),
            free_blocks: self.available_blocks(mount).max(0) as u32,
            reserved_blocks: vol.reserved_blocks(),
            inodes: vol.inodes(),
            free_inodes: vol.inodes() - (FIRST_INO - 1) - used,
            readonly: mount.readonly || mount.failed,
        })
    }
}
