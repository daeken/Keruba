//! Retain a tmpfs inode while file-cache pages can still be reached by a
//! mapping, even if the last name and open description have vanished.
use super::*;
use crate::layout::PAGE;

impl Vfs<'_> {
    pub fn shared_file(&self, node: Node, write: bool) -> Result<&[u8]> {
        if !self
            .tmpfs_for(node)
            .is_some_and(|m| m.kind == tmpfs::Kind::Tmpfs)
        {
            return Err(95);
        }
        if write {
            self.writable(node)?;
        }
        self.regular(node)
    }

    pub fn pin_shared(&mut self, node: Node, pages: usize) -> Result<()> {
        self.shared_file(node, false)?;
        let i = self.inode_index(node)?;
        let add = u16::try_from(pages).map_err(|_| EOVERFLOW)?;
        let count = self.pinned[i].checked_add(add).ok_or(EOVERFLOW)?;
        if self.pinned[i] == 0 && count > 0 {
            self.retain(node)?;
        }
        self.pinned[i] = count;
        Ok(())
    }

    pub fn unpin_shared(&mut self, node: Node) {
        let i = self.inode_index(node).expect("retained shared inode");
        self.pinned[i] = self.pinned[i].checked_sub(1).expect("mapped file page");
        if self.pinned[i] == 0 {
            self.release(node).expect("last mapped file page");
        }
    }

    pub fn has_shared_pages(&self, node: Node) -> bool {
        self.pinned
            .get(usize::from(node.index))
            .is_some_and(|n| *n > 0)
    }

    pub(super) fn has_mapped_files(&self, root: Node) -> bool {
        self.tmpfs_for(root).is_some_and(|mount| {
            self.pinned
                .iter()
                .enumerate()
                .any(|(i, &n)| n > 0 && self.inodes[i].tmpfs == Some(mount.slot))
        })
    }

    /// Only bytes below EOF are part of the file. A mapping may contain
    /// private tail bytes in the last partial page. Never extend the file.
    pub fn writeback_shared(&mut self, node: Node, offset: usize, data: &[u8; PAGE]) {
        let i = self.inode_index(node).expect("retained shared inode");
        let extent = self.inodes[i].data;
        assert!(self.pinned[i] > 0 && offset < extent.len);
        let n = PAGE.min(extent.len - offset);
        let start = extent.start + offset;
        if self.ram[start..start + n] != data[..n] {
            self.ram[start..start + n].copy_from_slice(&data[..n]);
            self.pages.write(i, offset, offset + n);
            let inode = &mut self.inodes[i];
            inode.metadata.mtime = self.now;
            inode.metadata.ctime = self.now;
            inode.changed(true);
        }
    }
}
