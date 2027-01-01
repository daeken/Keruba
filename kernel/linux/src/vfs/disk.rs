//! A single ext4 mount shares the VFS inode and pathname caches with RAM.
//! No device references survive a syscall. Only the kernel's serialized
//! disk owner supplies the device and scratch blocks, including for sync.
use super::*;
use crate::ext4::{self, BLOCK_SIZE, Block, Device, FIRST_INO, Metadata, ROOT_INO, Volume};

mod batch;
mod cache;
mod capacity;
mod devices;
mod dir;
mod import;
mod range;
mod record;
mod remount;
mod space;
pub use super::FsStats;
#[cfg(test)]
mod tests;
mod writeback;
mod xattr;
pub use batch::STAGE_BLOCKS;

const EIO: i32 = 5;
const EXDEV: i32 = 18;
pub const VDA_MAJOR: u32 = 254;

#[derive(Clone, Copy)]
pub(super) struct Backing {
    on_disk: bool,
    pub(super) dirty: bool,
    pub(super) contents: bool,
    attrs_changed: bool,
    unwritten: bool,
    pub(super) sectors: u32,
    layout: capacity::Layout,
}

impl Backing {
    pub(super) const NEW: Self = Self {
        on_disk: false,
        dirty: true,
        contents: true,
        attrs_changed: false,
        unwritten: false,
        sectors: 0,
        layout: capacity::Layout::EMPTY,
    };

    fn persisted(sectors: u32, layout: capacity::Layout, unwritten: bool) -> Self {
        Self {
            on_disk: true,
            dirty: false,
            contents: false,
            attrs_changed: false,
            unwritten,
            sectors,
            layout,
        }
    }
}

// One address per file page, plus partial pages, directory blocks and
// extent nodes. Excess preallocation falls back to staged writeback.
const PLACEMENT_BLOCKS: usize = if cfg!(feature = "large-root") {
    40960
} else {
    6144
};
#[cfg(not(keruba_dynamic_disk))]
pub(super) type Placements = ext4::Placements<MAX_INODES, PLACEMENT_BLOCKS>;
// Placement previews are optional and independent from the namespace size.
#[cfg(keruba_dynamic_disk)]
pub(super) type Placements = ext4::Placements<0, PLACEMENT_BLOCKS>;

#[cfg(keruba_dynamic_disk)]
type DiskSlot = core::num::NonZeroUsize;

#[cfg(keruba_dynamic_disk)]
type DiskNumbers = dynamic::vec::Vec<Option<DiskSlot>>;

pub(super) struct Mount {
    demand: bool,
    placements: Placements,
    root: Node,
    covered: Inode,
    volume: Volume,
    readonly: bool,
    failed: bool,
    // Only inodes present at the preceding writeback can be removed
    // from disk. They all fit in the cache, even when the bitmap is large.
    #[cfg(not(keruba_dynamic_disk))]
    deletes: [Option<(u32, u32)>; MAX_INODES],
    #[cfg(keruba_dynamic_disk)]
    deletes: dynamic::vec::Vec<Option<(u32, u32)>>,
    #[cfg(keruba_dynamic_disk)]
    numbers: DiskNumbers,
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

impl Inode {
    // Keep one policy for small, sparse and preallocated files. A writer
    // can reserve space or grow beyond the cache after the last unlink.
    fn held_on_disk(&self) -> bool {
        self.metadata.nlink == 0
            && self.refs != 0
            && self.kind() == S_IFREG
            && self.backing.is_some()
    }

    fn needs_disk_entry(&self) -> bool {
        self.metadata.nlink != 0 || self.held_on_disk()
    }
}

impl Vfs<'_> {
    #[cfg(keruba_dynamic_disk)]
    pub(super) fn record_disk_inode(&mut self, ino: u32, index: usize) {
        let slot = &mut self.disk.as_mut().expect("mounted ext4").numbers[ino as usize - 1];
        debug_assert!(slot.is_none());
        *slot = DiskSlot::new(index + 1);
    }

    pub fn ext4_root(&self) -> Option<Node> {
        self.disk.as_ref().map(|m| m.root)
    }

    pub fn on_ext4(&self, node: Node) -> bool {
        self.inode(node).is_ok_and(|i| i.backing.is_some())
    }

    pub fn readonly_ext4(&self, node: Node) -> bool {
        // Linux would remove the file capability on content changes.
        // Until those semantics exist, keep such files immutable on disk.
        #[cfg(feature = "server-root")]
        if self
            .disk_attr(usize::from(node.index))
            .is_some_and(ext4::Attributes::has_capability)
        {
            return self.on_ext4(node);
        }
        self.disk.as_ref().is_some_and(|m| m.readonly || m.failed) && self.on_ext4(node)
    }

    pub(super) fn same_mount(&self, from: Node, to: Node) -> Result<()> {
        if self.on_ext4(from) != self.on_ext4(to)
            || self.inode(from)?.tmpfs != self.inode(to)?.tmpfs
        {
            return Err(EXDEV);
        }
        Ok(())
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn check_directory_link_growth(&self, node: Node, delta: i32) -> Result<()> {
        let inode = self.dir(node)?;
        if delta > 0
            && inode.backing.is_some()
            && inode.metadata.nlink.saturating_add_signed(delta) > u32::from(u16::MAX)
        {
            return Err(EMLINK);
        }
        Ok(())
    }

    pub(super) fn check_removal(&self, e: DirectoryEntry) -> Result<()> {
        #[cfg(feature = "large-root")]
        if self.cgroup_file(e.node).is_some() {
            return Err(EPERM);
        }
        if self.ext4_root() == Some(e.node)
            || self.tmpfs_covering(e.node).is_some()
            || self.on_ext4(e.parent) != self.on_ext4(e.node)
        {
            return Err(EBUSY);
        }
        Ok(())
    }

    pub(super) fn reserve_inode(
        &self,
        parent: Node,
        entry: Option<&(usize, Name)>,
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
        if let Some((slot, name)) = entry {
            self.reserve_entry(parent, *slot, name, blocks as u32)?;
        } else {
            debug_assert!(kind == S_IFREG && blocks == 0);
            self.check_orphan_slot()?;
        }
        // An unlinked but open file must keep its number until last close.
        // A reclaimed inode number is reusable in the very same writeback.
        let per_group = mount.volume.inodes_per_group();
        let groups = mount.volume.inodes() / per_group;
        // Keep ordinary files near their parent. Spread new directories
        // across groups by counting the current namespace, including
        // changes that have not yet reached the disk.
        let home = (self.inode(parent)?.metadata.ino as u32 - 1) / per_group;
        let mut preferred = home;
        if kind == S_IFDIR && groups > 1 {
            preferred = (0..groups)
                .map(|step| (home + step) % groups)
                .min_by_key(|&g| {
                    self.ordinary_inodes()
                        .map(|(_, inode)| inode)
                        .filter(|i| {
                            i.backing.is_some()
                                && i.kind() == S_IFDIR
                                && (i.metadata.ino as u32 - 1) / per_group == g
                        })
                        .count()
                })
                .unwrap_or(home);
        }
        let first = (preferred * per_group + 1).max(FIRST_INO);
        #[cfg(keruba_dynamic_disk)]
        {
            // Mount validation accounts for every allocated nonreserved
            // inode. Publication and final release update this same map.
            let first = first as usize - 1;
            return (first..mount.numbers.len())
                .chain(FIRST_INO as usize - 1..first)
                .find(|&slot| mount.numbers[slot].is_none())
                .map(|slot| Some(slot as u32 + 1))
                .ok_or(ENOSPC);
        }
        #[cfg(not(keruba_dynamic_disk))]
        {
            let deleted = mount.deletes.iter().flatten().map(|&(ino, _)| ino);
            let live = self
                .ordinary_inodes()
                .map(|(_, inode)| inode)
                .filter(|inode| inode.backing.is_some())
                .map(|inode| inode.metadata.ino as u32);
            mount.volume.preview_inode(first, deleted, live).map(Some)
        }
    }

    pub(super) fn removed_link(&mut self, i: usize) {
        let inode = &mut self.inodes[i];
        if inode.held_on_disk() {
            // Keep the disk allocation and add a legacy orphan record on
            // sync. The descriptor remains readable past namespace removal.
            inode.changed(false);
            return;
        }
        let Some(backing) = &mut inode.backing else {
            return;
        };
        if inode.metadata.nlink == 0 {
            let ino = inode.metadata.ino as u32;
            let mount = self.disk.as_mut().expect("mounted inode");
            #[cfg(keruba_dynamic_disk)]
            if inode.refs == 0 {
                let slot = &mut mount.numbers[ino as usize - 1];
                if slot.is_some_and(|slot| slot.get() - 1 == i) {
                    *slot = None;
                }
            }
            if backing.on_disk {
                let deletion = Some((ino, backing.sectors));
                #[cfg(keruba_dynamic_disk)]
                {
                    debug_assert!(mount.deletes.len() < mount.deletes.capacity());
                    mount.deletes.push(deletion);
                }
                #[cfg(not(keruba_dynamic_disk))]
                {
                    let slot = mount
                        .deletes
                        .iter_mut()
                        .find(|d| d.is_none())
                        .expect("at most one deletion per persisted inode");
                    *slot = deletion;
                }
                backing.on_disk = false;
            }
        } else {
            backing.dirty = true;
        }
    }

    fn disk_children(&self, parent: Node) -> impl Iterator<Item = (u32, u32, &[u8])> {
        self.regular_entry_slots_from(parent, 0)
            .filter_map(move |slot| {
                let e = self.entry(slot)?;
                let inode = &self.inodes[usize::from(e.node.index)];
                inode.backing?;
                Some((inode.metadata.ino as u32, inode.kind(), e.name.bytes()))
            })
    }

    pub fn ext4_space(&self) -> Option<Space> {
        let mount = self.disk.as_ref()?;
        let vol = &mount.volume;
        let used = self
            .ordinary_inodes()
            .map(|(_, inode)| inode)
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
