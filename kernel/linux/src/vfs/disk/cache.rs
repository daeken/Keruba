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
    pub(in crate::vfs) fn ext4_cache_capacity(&self) -> usize {
        #[cfg(keruba_dynamic_disk)]
        if let Some(memory) = self.heap_memory {
            let free = usize::try_from(memory().1).unwrap_or(usize::MAX);
            // Keep the whole-file working set within the existing
            // writeback budget. Large ext4 I/O still uses range operations.
            return crate::layout::FILE_ARENA
                .min(free.saturating_add(self.inodes.disk_bytes_held()));
        }
        self.ram.len()
    }

    #[cfg(keruba_dynamic_disk)]
    pub(in crate::vfs) fn ext4_cache_space(&self, target: usize) -> usize {
        let other = self.inodes.disk_bytes_held() - self.inodes[target].data.capacity;
        self.ext4_cache_capacity().saturating_sub(other)
    }

    fn charges_ext4_cache(&self, _inode: &Inode) -> bool {
        #[cfg(keruba_dynamic_disk)]
        if self.heap_memory.is_some() {
            return _inode.backing.is_some();
        }
        true
    }

    /// Load a regular file for an open, exec or nonzero truncate. Callers
    /// retaining the inode pin its contents across other cache fills.
    pub fn cache_ext4_file(&mut self, node: Node, dev: &mut dyn Device) -> Result<()> {
        let i = self.inode_index(node)?;
        let inode = self.inodes[i];
        if !inode.unloaded() {
            return Ok(());
        }
        #[cfg(any(keruba_file_alias, all(test, keruba_dynamic_disk)))]
        if self.has_shared_pages(node) {
            return Err(26); // ETXTBSY
        }
        let mount = self.disk.as_ref().ok_or(EIO)?;
        let b = inode.backing.ok_or(EIO)?;
        if mount.failed || !b.on_disk || b.contents {
            return Err(EIO);
        }
        let len = usize::try_from(inode.metadata.size).map_err(|_| ENOSPC)?;
        if len > self.ext4_cache_capacity() {
            return Err(ENOSPC);
        }
        #[cfg(keruba_dynamic_disk)]
        let mut heap = if self.heap_memory.is_some() {
            self.reclaim_cache(i, len);
            if len > self.ext4_cache_space(i) {
                return Err(ENOSPC);
            }
            Some(HeapFile::zeroed(len)?)
        } else {
            None
        };
        #[cfg(keruba_dynamic_disk)]
        let heap_backed = heap.is_some();
        #[cfg(not(keruba_dynamic_disk))]
        let heap_backed = false;
        let start = if heap_backed {
            0
        } else {
            match self.find_gap(len, None) {
                Ok(start) => start,
                Err(ENOSPC) => {
                    self.reclaim_cache(i, len);
                    self.find_gap(len, None)?
                }
                Err(error) => return Err(error),
            }
        };
        let ino = inode.metadata.ino as u32;
        #[cfg(keruba_dynamic_disk)]
        self.pages.prepare(i, len)?;
        let volume = &self.disk.as_ref().ok_or(EIO)?.volume;
        #[cfg(keruba_dynamic_disk)]
        let out = heap
            .as_mut()
            .map_or_else(|| &mut self.ram[start..start + len], HeapFile::dense_mut);
        #[cfg(not(keruba_dynamic_disk))]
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
        #[cfg(keruba_dynamic_disk)]
        if let Some(heap) = heap {
            *self.inodes.contents_mut(i) = heap;
        }
        self.set_extent(
            i,
            Extent {
                start,
                len,
                capacity: len,
            },
        );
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
        #[cfg(any(keruba_file_alias, all(test, keruba_dynamic_disk)))]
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
        if desired > self.ext4_cache_capacity() as u64 {
            return false;
        }
        let mut free = self.ext4_cache_capacity();
        for i in self.resident_extent_indices() {
            let other = &self.inodes[i];
            if i != target && self.charges_ext4_cache(other) && !other.reclaimable() {
                free = free.saturating_sub(other.data.capacity);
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
        let mut free = self.ext4_cache_capacity();
        let mut dirty = false;
        for i in self.resident_extent_indices() {
            if i == target {
                continue;
            }
            let other = &self.inodes[i];
            if !self.charges_ext4_cache(other) {
                continue;
            }
            if other.reclaimable() {
                if other.backing.is_some_and(|b| b.on_disk && !b.contents) {
                    continue;
                }
                dirty = true;
            }
            free = free.saturating_sub(other.data.capacity);
        }
        dirty && desired > free as u64
    }

    /// Free only clean, unpinned file data. Never drop the namespace,
    /// symlinks, unlinked open files or unsynced writes. Pack the surviving
    /// extents on pressure, leaving the requesting file next to free space.
    #[cfg(not(keruba_dynamic_disk))]
    pub(in crate::vfs) fn reclaim_cache(&mut self, target: usize, requested: usize) {
        if !self.disk.as_ref().is_some_and(|m| m.demand) || requested > self.ram.len() {
            return;
        }
        let mut available = self.ram.len()
            - self
                .resident_extent_indices()
                .map(|i| self.inodes[i].data.capacity)
                .sum::<usize>()
            + self.inodes[target].data.capacity;
        let mut from = 0;
        while available < requested {
            let Some(i) = self.next_resident_extent(from).filter(|&i| i < MAX_INODES) else {
                break;
            };
            from = i + 1;
            let inode = &self.inodes[i];
            if i != target
                && inode.reclaimable()
                && inode.backing.is_some_and(|b| b.on_disk && !b.contents)
            {
                available += inode.data.capacity;
                self.pages.resize(i, 0);
                self.set_extent(i, Extent::EMPTY);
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
            let mut from = 0;
            while let Some(i) = self.next_resident_extent(from) {
                from = i + 1;
                let start = &mut self.inodes[i].data.start;
                *start = packing::rotated_start(*start, old.start, old.capacity, used);
            }
        }
    }
    #[cfg(keruba_dynamic_disk)]
    pub(in crate::vfs) fn reclaim_cache(&mut self, target: usize, requested: usize) {
        if !self.disk.as_ref().is_some_and(|m| m.demand) || requested > self.ext4_cache_capacity() {
            return;
        }
        if self.heap_memory.is_some() {
            let mut from = (0, 0);
            while requested > self.ext4_cache_space(target) {
                let Some(i) = self.inodes.next_extent(from) else {
                    break;
                };
                let inode = &self.inodes[i];
                from = (inode.data.start, i + 1);
                if i != target
                    && inode.reclaimable()
                    && inode.backing.is_some_and(|b| b.on_disk && !b.contents)
                {
                    self.pages.resize(i, 0);
                    self.set_extent(i, Extent::EMPTY);
                }
            }
            return;
        }
        let mut available =
            self.ram.len() - self.inodes.bytes_held() + self.inodes[target].data.capacity;
        let mut from = (0, 0);
        while available < requested {
            let Some(i) = self.inodes.next_extent(from) else {
                break;
            };
            let inode = &self.inodes[i];
            from = (inode.data.start, i + 1);
            if i != target
                && inode.reclaimable()
                && inode.backing.is_some_and(|b| b.on_disk && !b.contents)
            {
                available += inode.data.capacity;
                self.pages.resize(i, 0);
                self.set_extent(i, Extent::EMPTY);
            }
        }
        let mut used = 0;
        let mut from = (0, 0);
        while let Some(i) = self.inodes.next_extent(from) {
            let old = self.inodes[i].data;
            from = (old.start, i + 1);
            if used != old.start {
                self.ram
                    .copy_within(old.start..old.start + old.capacity, used);
                self.set_extent(i, Extent { start: used, ..old });
            }
            used += old.capacity;
        }
        let target_extent = self.inodes[target].data;
        if packing::needs_rotation(target_extent.start, target_extent.capacity, used) {
            let end = target_extent.start + target_extent.capacity;
            self.ram[target_extent.start..used].rotate_left(target_extent.capacity);
            self.set_extent(target, Extent::EMPTY);
            let mut from = (end, 0);
            while let Some(i) = self.inodes.next_extent(from) {
                let old = self.inodes[i].data;
                from = (old.start, i + 1);
                self.set_extent(
                    i,
                    Extent {
                        start: packing::rotated_start(
                            old.start,
                            target_extent.start,
                            target_extent.capacity,
                            used,
                        ),
                        ..old
                    },
                );
            }
            self.set_extent(
                target,
                Extent {
                    start: used - target_extent.capacity,
                    ..target_extent
                },
            );
        }
    }
}
