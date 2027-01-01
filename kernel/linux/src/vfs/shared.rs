//! Retain each inode until the mapping cache has released its last page.
use super::*;
use crate::layout::PAGE;

impl Vfs<'_> {
    fn shared_write_rights(&self, node: Node, may_write: bool) -> Result<bool> {
        let sealed = if let Some(seals) = self.inode(node)?.memfd_seals {
            seals.write_sealed()
        } else if self
            .tmpfs_for(node)
            .is_some_and(|m| m.kind == tmpfs::Kind::Tmpfs)
        {
            false
        } else {
            return Err(95);
        };
        if may_write {
            self.writable(node)?;
        }
        Ok(may_write && !sealed)
    }

    #[cfg(keruba_shared)]
    pub fn shared_file(&self, node: Node, may_write: bool) -> Result<(&[u8], bool)> {
        let writable = self.shared_write_rights(node, may_write)?;
        Ok((self.regular(node)?, writable))
    }

    #[cfg(keruba_dynamic_disk)]
    pub fn shared_file_view(&self, node: Node, may_write: bool) -> Result<(FileView<'_>, bool)> {
        let writable = self.shared_write_rights(node, may_write)?;
        Ok((self.file_view(node)?, writable))
    }

    #[cfg(keruba_dynamic_disk)]
    pub fn prepare_shared_resident(
        &mut self,
        node: Node,
        range: core::ops::Range<usize>,
    ) -> Result<()> {
        let i = self.inode_index(node)?;
        if self.sparse_heap(i) {
            let inode = self.inodes[i];
            let limit = self.sparse_page_limit(i);
            let contents = self.inodes.contents_mut(i);
            contents.reserve_shared(range.start, range.end, limit)?;
            let capacity = contents.resident_bytes();
            self.account_tmpfs(inode.tmpfs, (1, inode.data.capacity), (1, capacity));
            self.inodes.set(
                i,
                Inode {
                    data: Extent {
                        capacity,
                        ..inode.data
                    },
                    ..inode
                },
            );
        }
        Ok(())
    }

    fn shared_pins(&self, index: usize) -> usize {
        #[cfg(keruba_shared)]
        return usize::from(self.pinned[index]);
        #[cfg(keruba_dynamic_disk)]
        return self.inodes[index].shared_pins;
    }

    fn set_shared_pins(&mut self, index: usize, pins: usize) {
        #[cfg(keruba_shared)]
        {
            self.pinned[index] = u16::try_from(pins).expect("bounded static file pins");
        }
        #[cfg(keruba_dynamic_disk)]
        {
            self.inodes[index].shared_pins = pins;
        }
    }

    pub fn pin_shared(&mut self, node: Node, pages: usize) -> Result<()> {
        if pages == 0 {
            return Ok(());
        }
        #[cfg(keruba_shared)]
        if !self.ext4_unloaded(node) {
            self.shared_file(node, false)?;
        }
        #[cfg(keruba_dynamic_disk)]
        if !self.on_ext4(node) {
            self.shared_file_view(node, false)?;
        }
        let i = self.inode_index(node)?;
        let previous = self.shared_pins(i);
        let count = previous.checked_add(pages).ok_or(EOVERFLOW)?;
        #[cfg(keruba_shared)]
        u16::try_from(count).map_err(|_| EOVERFLOW)?;
        if previous == 0 {
            self.retain(node)?;
        }
        self.set_shared_pins(i, count);
        Ok(())
    }

    pub fn unpin_shared(&mut self, node: Node) {
        let i = self.inode_index(node).expect("retained shared inode");
        let count = self
            .shared_pins(i)
            .checked_sub(1)
            .expect("mapped file page");
        self.set_shared_pins(i, count);
        if count == 0 {
            self.release(node).expect("last mapped file page");
        }
    }

    pub fn has_shared_pages(&self, node: Node) -> bool {
        self.inode_index(node)
            .is_ok_and(|i| self.shared_pins(i) > 0)
    }

    pub(super) fn has_pinned_ext4(&self) -> bool {
        #[cfg(keruba_shared)]
        return self
            .pinned
            .iter()
            .zip(self.inodes.iter())
            .any(|(&n, inode)| n > 0 && inode.backing.is_some());
        #[cfg(keruba_dynamic_disk)]
        return self
            .inodes
            .iter()
            .any(|inode| inode.shared_pins > 0 && inode.backing.is_some());
    }

    #[cfg(feature = "large-root")]
    pub(super) fn has_mapped_files(&self, root: Node) -> bool {
        self.tmpfs_for(root).is_some_and(|mount| {
            #[cfg(keruba_shared)]
            return self
                .pinned
                .iter()
                .enumerate()
                .any(|(i, &n)| n > 0 && self.inodes[i].tmpfs == Some(mount.slot));
            #[cfg(keruba_dynamic_disk)]
            return self
                .inodes
                .iter()
                .any(|inode| inode.shared_pins > 0 && inode.tmpfs == Some(mount.slot));
        })
    }

    /// Only bytes below EOF are part of the file.
    pub fn writeback_shared(&mut self, node: Node, offset: usize, data: &[u8; PAGE]) {
        let i = self.inode_index(node).expect("retained shared inode");
        let extent = self.inodes[i].data;
        assert!(self.shared_pins(i) > 0 && offset < extent.len);
        let n = PAGE.min(extent.len - offset);
        #[cfg(keruba_dynamic_disk)]
        if self.sparse_heap(i) {
            let contents = self.inodes.contents_mut(i);
            let mut previous = [0; PAGE];
            contents.read(offset, &mut previous[..n]);
            if previous[..n] == data[..n] {
                return;
            }
            contents.write_shared(offset, &data[..n]);
            self.changed_shared_inode(i);
            return;
        }
        let extent = self.extent_bytes_mut(i);
        if extent[offset..offset + n] != data[..n] {
            extent[offset..offset + n].copy_from_slice(&data[..n]);
            self.pages.write(i, offset, offset + n);
            self.changed_shared_inode(i);
        }
    }

    fn changed_shared_inode(&mut self, i: usize) {
        let inode = &mut self.inodes[i];
        inode.metadata.mtime = self.now;
        inode.metadata.ctime = self.now;
        inode.changed(true);
    }
}

#[cfg(all(test, keruba_dynamic_disk))]
mod tests {
    use super::*;

    #[test]
    fn sparse_shared_writeback_preserves_logical_eof_and_survives_detach() {
        let mut fs = Vfs::new_disk_heap(|| (1 << 24, 1 << 24));
        let node = fs.memfd(b"shared", 0).unwrap().node;
        fs.write(node, 0, b"head", false).unwrap();
        fs.pin_shared(node, 2).unwrap();
        fs.prepare_shared_resident(node, 0..PAGE).unwrap();

        // A same-length truncate must not discard the prepared tail.
        fs.truncate(node, 4).unwrap();
        assert_eq!(fs.truncate(node, 3), Err(16));
        let far = 1 << 30;
        fs.truncate(node, far + 4).unwrap();
        fs.prepare_shared_resident(node, far as usize..far as usize + PAGE)
            .unwrap();
        assert_eq!(fs.blocks(node), Ok(16));
        assert_eq!(fs.seek(node, 0, far as i64, 3), Err(ENXIO));

        let mut data = [0x55; PAGE];
        data[..4].copy_from_slice(b"next");
        fs.writeback_shared(node, 0, &data);
        fs.release(node).unwrap();
        assert_eq!(fs.stat(node).unwrap().size, far + 4);
        assert_eq!(fs.stat(node).unwrap().nlink, 0);
        fs.writeback_shared(node, far as usize, &data);
        assert_eq!(fs.seek(node, 0, far as i64, 3), Ok(far));

        let mut out = [0; 8];
        assert_eq!(fs.read_at(node, 0, &mut out), Ok(8));
        assert_eq!(&out[..8], b"next\x55\x55\x55\x55");
        assert_eq!(fs.read_at(node, far, &mut out), Ok(4));
        assert_eq!(&out[..4], b"next");
        fs.unpin_shared(node);
        assert_eq!(fs.stat(node).unwrap().size, far + 4);
        fs.unpin_shared(node);
        assert_eq!(fs.stat(node), Err(ENOENT));
        fs.assert_drained();
    }

    #[test]
    fn sparse_shared_admission_failure_keeps_eof_and_allocated_sectors() {
        let mut fs = Vfs::new_disk_heap(|| (1 << 24, 1 << 24));
        let node = fs.memfd(b"shared", 0).unwrap().node;
        fs.write(node, 0, b"head", false).unwrap();
        fs.truncate(node, (3 * PAGE) as u64).unwrap();
        fs.pin_shared(node, 3).unwrap();
        dynamic::fail_after(1);
        assert_eq!(fs.prepare_shared_resident(node, 0..3 * PAGE), Err(ENOSPC));
        assert_eq!(fs.blocks(node), Ok(8));
        assert_eq!(fs.stat(node).unwrap().size, (3 * PAGE) as u64);
        assert_eq!(fs.seek(node, 0, PAGE as i64, 3), Err(ENXIO));

        fs.prepare_shared_resident(node, 0..3 * PAGE).unwrap();
        assert_eq!(fs.blocks(node), Ok(24));
        assert_eq!(fs.seek(node, 0, PAGE as i64, 3), Err(ENXIO));
        for _ in 0..3 {
            fs.unpin_shared(node);
        }
        fs.release(node).unwrap();
    }
}
