//! Whole-file cache for the disk personality. Namespace and inode metadata
//! stay live. An unloaded regular file has a nonzero size but no RAM extent.
//! The disk owner passes the device for each fill. No I/O reference escapes.
use super::*;

mod packing;

#[cfg(test)]
mod tests;

impl Inode {
    pub(in crate::vfs) fn unloaded(&self) -> bool {
        self.backing.is_some()
            && self.kind() == S_IFREG
            && self.metadata.size != 0
            && self.data.len == 0
    }

    fn reclaimable(&self) -> bool {
        self.backing.is_some()
            && self.kind() == S_IFREG
            && self.data.len != 0
            && self.metadata.nlink > 0
            && self.refs == 0
    }
}

impl Vfs<'_> {
    /// Load a regular file for an open, exec or nonzero truncate. Callers
    /// retaining the inode pin its contents across other cache fills.
    pub fn cache_ext4_file(&mut self, node: Node, dev: &mut dyn Device) -> Result<()> {
        let i = self.inode_index(node)?;
        let inode = self.inodes[i];
        if !inode.unloaded() {
            return Ok(());
        }
        #[cfg(keruba_shared)]
        if self.has_shared_pages(node) {
            return Err(26); // ETXTBSY
        }
        let mount = self.disk.as_ref().ok_or(EIO)?;
        let b = inode.backing.ok_or(EIO)?;
        if mount.failed || !b.on_disk || b.contents {
            return Err(EIO);
        }
        let len = usize::try_from(inode.metadata.size).map_err(|_| ENOSPC)?;
        if len > self.ram.len() {
            return Err(ENOSPC);
        }
        let start = match self.find_gap(len, None) {
            Ok(start) => start,
            Err(ENOSPC) => {
                self.reclaim_cache(i, len);
                self.find_gap(len, None)?
            }
            Err(error) => return Err(error),
        };
        let ino = inode.metadata.ino as u32;
        let volume = &self.disk.as_ref().ok_or(EIO)?.volume;
        let out = &mut self.ram[start..start + len];
        if volume.read(dev, ino, 0, out)? != len {
            return Err(EIO);
        }
        self.pages.resize(i, len);
        let result = volume.initialized_blocks(dev, ino, |first, count| {
            let offset = first as usize * BLOCK_SIZE;
            let end = offset + count as usize * BLOCK_SIZE;
            if offset < len {
                self.pages.write(i, offset, end.min(len));
            }
            Ok(())
        });
        if let Err(error) = result {
            self.pages.resize(i, 0);
            return Err(error);
        }
        // Only expose the extent after all data and page metadata arrived.
        self.inodes[i].data = Extent {
            start,
            len,
            capacity: len,
        };
        Ok(())
    }

    /// The whole-file path may reclaim other closed files, but neither
    /// resident RAM files nor other pinned contents. Keep a large inode on
    /// disk when there is no possible contiguous allocation after packing.
    pub fn ext4_fits(&self, node: Node, end: Option<u64>) -> bool {
        let Ok(target) = self.inode_index(node) else {
            return true;
        };
        let inode = &self.inodes[target];
        if inode.backing.is_none() || inode.kind() != S_IFREG || !inode.needs_disk_entry() {
            return true;
        }
        #[cfg(keruba_shared)]
        if self.has_shared_pages(node) {
            return false;
        }
        // Unwritten extents can be allocated past EOF. Their reservation
        // belongs to the extent map and cannot be represented by RAM bytes.
        if inode.backing.is_some_and(|b| b.unwritten && !b.contents) {
            return false;
        }
        let desired = end.unwrap_or(inode.metadata.size);
        if desired <= inode.data.capacity as u64 {
            return true;
        }
        if desired > self.ram.len() as u64 {
            return false;
        }
        let mut free = self.ram.len();
        for (i, other) in self.inodes.iter().enumerate() {
            if i != target && other.data.capacity != 0 && !other.reclaimable() {
                free -= other.data.capacity;
            }
        }
        desired <= free as u64
    }

    /// True if a fill, truncate or write needs space currently held by
    /// closed dirty files. None denotes an append at the current EOF.
    pub fn cache_writeback_needed(&self, node: Node, offset: Option<u64>, bytes: usize) -> bool {
        if !self.disk.as_ref().is_some_and(|m| m.demand) {
            return false;
        }
        let Ok(target) = self.inode_index(node) else {
            return false;
        };
        let inode = &self.inodes[target];
        if inode.kind() != S_IFREG || inode.backing.is_none() {
            return false;
        }
        let desired = offset
            .unwrap_or(inode.metadata.size)
            .saturating_add(bytes as u64);
        if desired <= inode.data.capacity as u64 {
            return false;
        }
        let mut free = self.ram.len();
        let mut dirty = false;
        for (i, other) in self.inodes.iter().enumerate() {
            if i == target || other.data.capacity == 0 {
                continue;
            }
            if other.reclaimable() {
                if other.backing.is_some_and(|b| b.on_disk && !b.contents) {
                    continue;
                }
                dirty = true;
            }
            free -= other.data.capacity;
        }
        dirty && desired > free as u64
    }

    /// Free only clean, unpinned file data. Never drop the namespace,
    /// symlinks, unlinked open files or unsynced writes. Pack the surviving
    /// extents on pressure, leaving the requesting file next to free space.
    pub(in crate::vfs) fn reclaim_cache(&mut self, target: usize, requested: usize) {
        if !self.disk.as_ref().is_some_and(|m| m.demand) || requested > self.ram.len() {
            return;
        }
        let mut available = self.ram.len()
            - self.inodes.iter().map(|i| i.data.capacity).sum::<usize>()
            + self.inodes[target].data.capacity;
        for (i, inode) in self.inodes[..MAX_INODES].iter_mut().enumerate() {
            if available >= requested {
                break;
            }
            if i != target
                && inode.reclaimable()
                && inode.backing.is_some_and(|b| b.on_disk && !b.contents)
            {
                available += inode.data.capacity;
                self.pages.resize(i, 0);
                inode.data = Extent::EMPTY;
            }
        }
        let mut used = 0;
        let mut order = [0; MAX_INODES + info::SLOTS];
        for &i in self.ordered_extents(&mut order, None) {
            let inode = &mut self.inodes[usize::from(i)];
            let old = inode.data;
            if used != old.start {
                self.ram
                    .copy_within(old.start..old.start + old.capacity, used);
                inode.data.start = used;
            }
            used += old.capacity;
        }
        let old = self.inodes[target].data;
        if packing::needs_rotation(old.start, old.capacity, used) {
            self.ram[old.start..used].rotate_left(old.capacity);
            for inode in self.inodes.iter_mut() {
                if inode.data.capacity != 0 {
                    inode.data.start =
                        packing::rotated_start(inode.data.start, old.start, old.capacity, used);
                }
            }
        }
    }
}
