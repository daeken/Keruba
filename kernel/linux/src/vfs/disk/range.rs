//! Direct I/O for disk files that cannot fit alongside the pinned working
//! set. Preserve the same inode and open descriptions across transitions.
use super::*;
use batch::Batch;

#[cfg(any(keruba_file_alias, all(test, keruba_dynamic_disk)))]
mod shared;
#[cfg(test)]
mod tests;

use ext4::{MAX_FILE_BYTES as MAX_SIZE, Reserve};
const EFBIG: i32 = 27;

enum Change<'a> {
    Write { offset: u64, data: &'a [u8] },
    Truncate(u64),
    Reserve(Reserve),
}

impl Vfs<'_> {
    pub fn ext4_unloaded(&self, node: Node) -> bool {
        self.inode(node).is_ok_and(Inode::unloaded)
    }

    // Admit the last unlink before changing the namespace. Even a new,
    // resident file may need disk backing on a later sync or range edit.
    pub(in crate::vfs) fn check_last_link(&self, node: Node) -> Result<()> {
        let inode = self.inode(node)?;
        if inode.refs != 0
            && inode.metadata.nlink == 1
            && inode.kind() == S_IFREG
            && inode.backing.is_some()
        {
            self.check_orphan_slot()?;
        }
        Ok(())
    }

    pub(in crate::vfs) fn check_orphan_slot(&self) -> Result<()> {
        if self.inodes.iter().filter(|i| i.held_on_disk()).count() >= ext4::MAX_ORPHANS {
            return Err(ENOSPC);
        }
        Ok(())
    }

    fn range_source(&self, node: Node) -> Result<(&Volume, u32)> {
        let mount = self.disk.as_ref().ok_or(EIO)?;
        let inode = self.inode(node)?;
        if mount.failed
            || !inode.unloaded()
            || !inode.backing.is_some_and(|b| b.on_disk && !b.contents)
        {
            return Err(EIO);
        }
        Ok((&mount.volume, inode.metadata.ino as u32))
    }

    /// As with a borrowed regular-file slice the caller records access
    /// time after a successful transfer, not when staging a sendfile.
    pub fn read_ext4_range(
        &self,
        node: Node,
        dev: &mut dyn Device,
        offset: u64,
        out: &mut [u8],
    ) -> Result<usize> {
        let (volume, ino) = self.range_source(node)?;
        volume.read(dev, ino, offset, out)
    }

    pub fn seek_ext4_range(
        &self,
        node: Node,
        dev: &mut dyn Device,
        delta: i64,
        data: bool,
    ) -> Result<u64> {
        let (volume, ino) = self.range_source(node)?;
        let size = self.inode(node)?.metadata.size;
        let mut pos = u64::try_from(delta).map_err(|_| EINVAL)?;
        if pos >= size {
            return Err(ENXIO);
        }
        let mut found = false;
        volume.initialized_blocks(dev, ino, |first, count| {
            let start = u64::from(first) * BLOCK_SIZE as u64;
            let end = (u64::from(first) + u64::from(count)) * BLOCK_SIZE as u64;
            if end > pos && !found {
                if data {
                    pos = pos.max(start);
                    found = true;
                } else if start <= pos {
                    pos = end;
                }
            }
            Ok(())
        })?;
        if data && (!found || pos >= size) {
            return Err(ENXIO);
        }
        Ok(pos.min(size))
    }

    /// First publish any pending namespace and cached changes. For a new
    /// inode this establishes the name and initial extent map. A subsequent
    /// failed range operation leaves this pre-edit state intact.
    fn prepare_range(
        &mut self,
        node: Node,
        dev: &mut dyn Device,
        staging: &mut [Block],
    ) -> Result<usize> {
        self.writable(node)?;
        let index = self.inode_index(node)?;
        let inode = &self.inodes[index];
        check_regular(inode)?;
        if inode.backing.is_none() || !inode.needs_disk_entry() {
            return Err(EINVAL);
        }
        let mount = self.disk.as_ref().ok_or(EIO)?;
        if mount.failed {
            return Err(EIO);
        }
        if mount.deletes.iter().any(Option::is_some)
            || self
                .inodes
                .iter()
                .any(|i| i.needs_disk_entry() && i.backing.is_some_and(|b| b.dirty))
        {
            self.sync_ext4(dev, staging)?;
        }
        Ok(index)
    }

    pub fn truncate_ext4_range(
        &mut self,
        node: Node,
        len: u64,
        dev: &mut dyn Device,
        staging: &mut [Block],
    ) -> Result<()> {
        if len > MAX_SIZE {
            return Err(EFBIG);
        }
        #[cfg(any(keruba_file_alias, all(test, keruba_dynamic_disk)))]
        if self.has_shared_pages(node) && len < self.inode(node)?.metadata.size {
            return Err(EBUSY);
        }
        let index = self.prepare_range(node, dev, staging)?;
        self.publish_range(index, Change::Truncate(len), dev, staging)
    }

    pub fn write_ext4_range(
        &mut self,
        node: Node,
        offset: u64,
        data: &[u8],
        dev: &mut dyn Device,
        staging: &mut [Block],
    ) -> Result<(usize, u64)> {
        if data.is_empty() {
            return Ok((0, offset));
        }
        if offset >= MAX_SIZE {
            return Err(EFBIG);
        }
        let index = self.prepare_range(node, dev, staging)?;
        let mut count = data.len().min((MAX_SIZE - offset) as usize);
        loop {
            let end = offset + count as u64;
            let edit = Change::Write {
                offset,
                data: &data[..count],
            };
            match self.publish_range(index, edit, dev, staging) {
                Ok(()) => return Ok((count, end)),
                Err(ENOSPC) => {
                    // Each attempt is staged. Retry a shorter prefix only
                    // when removing at least one logical page could help.
                    let boundary = (end - 1) / BLOCK_SIZE as u64 * BLOCK_SIZE as u64;
                    if boundary <= offset {
                        return Err(ENOSPC);
                    }
                    count = (boundary - offset) as usize;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// A reservation must be durable before reporting success. Otherwise a
    /// competing writer could claim the caller's promised physical blocks.
    pub fn fallocate_ext4(
        &mut self,
        node: Node,
        mode: u32,
        offset: i64,
        len: i64,
        dev: &mut dyn Device,
        staging: &mut [Block],
    ) -> Result<()> {
        let request = Reserve::new(mode, offset, len)?;
        let inode = self.inode(node)?;
        if inode.backing.is_none() || !inode.needs_disk_entry() {
            return Err(95);
        }
        #[cfg(any(keruba_file_alias, all(test, keruba_dynamic_disk)))]
        if mode > 1 && self.has_shared_pages(node) {
            return Err(EBUSY);
        }
        let index = self.prepare_range(node, dev, staging)?;
        self.publish_range(index, Change::Reserve(request), dev, staging)
    }

    fn publish_range(
        &mut self,
        index: usize,
        change: Change<'_>,
        dev: &mut dyn Device,
        staging: &mut [Block],
    ) -> Result<()> {
        let now = self.now;
        self.publish_range_edit(index, dev, staging, |volume, batch, ino, stat| {
            stat.mtime = now;
            stat.ctime = now;
            match change {
                Change::Write { offset, data } => {
                    stat.size = stat.size.max(offset + data.len() as u64);
                    volume.edit_range(batch, ino, stat.ext4_metadata()?, offset, data)?;
                }
                Change::Truncate(len) => {
                    stat.size = len;
                    volume.edit_range(batch, ino, stat.ext4_metadata()?, len, &[])?;
                }
                Change::Reserve(request) => {
                    stat.size = request.size(stat.size);
                    volume.reserve_range(batch, ino, stat.ext4_metadata()?, request)?;
                }
            }
            Ok(true)
        })?;
        let node = Node::new(index as InodeIndex, self.inodes[index].generation);
        self.notify_file(node, inotify::MODIFY, None);
        Ok(())
    }

    fn publish_range_edit(
        &mut self,
        index: usize,
        dev: &mut dyn Device,
        staging: &mut [Block],
        edit: impl FnOnce(&mut Volume, &mut Batch<'_>, u32, &mut Stat) -> Result<bool>,
    ) -> Result<()> {
        let inode = &self.inodes[index];
        let mount = self.disk.as_ref().ok_or(EIO)?;
        let b = inode.backing.ok_or(EIO)?;
        if !b.on_disk || b.dirty || b.contents {
            return Err(EIO);
        }
        let mut stat = inode.metadata;
        let ino = stat.ino as u32;
        let (mut volume, ordered) = mount.volume.stage()?;
        let mut batch = Batch::new(dev, staging, ordered);
        volume.unpack_held(&mut batch)?;
        if !edit(&mut volume, &mut batch, ino, &mut stat)? {
            return Ok(());
        }
        let sectors = volume.allocated_sectors(&mut batch, ino)?;
        let mut placements = Placements::EMPTY;
        let mut layout = capacity::Layout::EMPTY;
        for (slot, other) in self.ordinary_inodes() {
            if slot != index && other.backing.is_some_and(|b| b.on_disk) {
                placements.retain(&mount.placements, other.metadata.ino as u32);
            }
        }
        let unwritten = placements.observe(&volume, &mut batch, ino, |_, count| {
            layout.add_extent(count);
            Ok(())
        })?;
        self.stage_held(&mut volume, &mut batch)?;
        volume.sync(&mut batch)?;
        self.disk
            .as_mut()
            .ok_or(EIO)?
            .commit(batch, volume, placements)?;
        self.pages.resize(index, 0);
        self.set_extent(index, Extent::EMPTY);
        let inode = &mut self.inodes[index];
        inode.metadata = stat;
        inode.backing = Some(Backing::persisted(sectors, layout, unwritten));
        Ok(())
    }
}
