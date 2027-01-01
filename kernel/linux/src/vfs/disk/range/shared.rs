use super::*;
use core::ops::Range;

#[cfg(test)]
mod tests;

impl Vfs<'_> {
    /// Admit the file-backed portion of a shared mapping. Once pinned, the
    /// inode uses range I/O and the mapping owns the only RAM image of its pages.
    pub fn prepare_shared_ext4(
        &mut self,
        node: Node,
        range: Range<usize>,
        writable: bool,
        dev: &mut dyn Device,
        staging: &mut [Block],
    ) -> Result<()> {
        self.stage_shared_ext4(node, range, writable, dev, staging)
            .map(|_| ())
    }

    /// Prepare a shared mapping and, when the file is resident, copy its
    /// mapped pages into the start of staging before releasing the extent.
    /// Returns false when the caller must obtain the pages via range I/O.
    pub fn stage_shared_ext4(
        &mut self,
        node: Node,
        range: Range<usize>,
        writable: bool,
        dev: &mut dyn Device,
        staging: &mut [Block],
    ) -> Result<bool> {
        let index = self.inode_index(node)?;
        let inode = &self.inodes[index];
        check_regular(inode)?;
        let Some(backing) = inode.backing else {
            return Err(95);
        };
        if !inode.needs_disk_entry() {
            return Err(95);
        }
        if range.is_empty()
            || !range.start.is_multiple_of(BLOCK_SIZE)
            || !range.end.is_multiple_of(BLOCK_SIZE)
        {
            return Err(EINVAL);
        }
        if range.end as u64 > inode.metadata.size.next_multiple_of(BLOCK_SIZE as u64) {
            return Err(95);
        }
        let mount = self.disk.as_ref().ok_or(EIO)?;
        if mount.failed {
            return Err(EIO);
        }
        if writable && mount.readonly {
            return Err(30);
        }
        let persisted = backing.on_disk && !backing.dirty && !backing.contents;
        if !mount.readonly && (writable || !persisted) {
            self.prepare_range(node, dev, staging)?;
        }

        if writable {
            let pages = (range.start / BLOCK_SIZE) as u32..(range.end / BLOCK_SIZE) as u32;
            self.publish_range_edit(index, dev, staging, |volume, batch, ino, _| {
                volume.materialize_shared(
                    batch,
                    ino,
                    pages,
                    #[cfg(keruba_dynamic_disk)]
                    Batch::prepare_shared_zero,
                )
            })?;
        }
        let inode = &self.inodes[index];
        if !inode
            .backing
            .is_some_and(|b| b.on_disk && !b.dirty && !b.contents)
        {
            return Err(EIO);
        }
        let staged = if !inode.unloaded()
            && let Some(dst) = staging.get_mut(..range.len() / BLOCK_SIZE)
        {
            let end = range.end.min(inode.metadata.size as usize);
            let src = self.extent_bytes(index).get(range.start..end).ok_or(EIO)?;
            let dst = dst.as_flattened_mut();
            dst[..src.len()].copy_from_slice(src);
            dst[src.len()..].fill(0);
            true
        } else {
            false
        };
        if inode.data.capacity != 0 {
            self.pages.resize(index, 0);
            self.set_extent(index, Extent::EMPTY);
        }
        Ok(staged)
    }

    /// Commit changed bytes from one mapped inode. Runtime mappings may span
    /// multiple transactions, and the caller retains every page until success.
    pub fn writeback_shared_ext4(
        &mut self,
        node: Node,
        pages: impl Iterator<Item = (usize, usize)>,
        mut load: impl FnMut(usize, &mut Block),
        dev: &mut dyn Device,
        staging: &mut [Block],
    ) -> Result<()> {
        if !self.has_shared_pages(node) {
            return Err(EINVAL);
        }
        self.range_source(node)?;
        if self.disk.as_ref().ok_or(EIO)?.readonly {
            // A read-only mount cannot have writable ext4 aliases.
            return Ok(());
        }
        let mut pages = pages.peekable();
        if pages.peek().is_none() {
            return Ok(());
        }
        let index = self.prepare_range(node, dev, staging)?;
        let now = self.now;
        // Data occupies at most half the staging arena. Leave the rest
        // for inode metadata, held inodes and filesystem bookkeeping.
        #[cfg(keruba_dynamic_disk)]
        let batch_pages = staging.len().min(batch::STAGE_BLOCKS).div_ceil(2).max(1);
        #[cfg(not(keruba_dynamic_disk))]
        let batch_pages = usize::MAX;
        while pages.peek().is_some() {
            self.publish_range_edit(index, dev, staging, |volume, batch, ino, stat| {
                stat.mtime = now;
                stat.ctime = now;
                volume.write_shared_pages(
                    batch,
                    ino,
                    stat.ext4_metadata()?,
                    pages.by_ref().take(batch_pages),
                    &mut load,
                )
            })?;
        }
        Ok(())
    }
}
