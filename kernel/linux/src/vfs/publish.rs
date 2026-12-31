//! File publication without an intermediate visible directory entry.
use super::*;

impl Name {
    // Linux keeps the anonymous description's original #inode (deleted)
    // in proc, even when the inode later gains one or more real links.
    fn temporary(mut ino: u64) -> Self {
        let mut name = Self::EMPTY;
        name.bytes[0] = b'#';
        let mut n = 1;
        loop {
            name.bytes[n] = b'0' + (ino % 10) as u8;
            n += 1;
            ino /= 10;
            if ino == 0 {
                break;
            }
        }
        name.bytes[1..n].reverse();
        name.len = n as u8;
        name
    }
}

impl Vfs<'_> {
    /// The caller opens a directory with O_TMPFILE. Reserve the inode
    /// and a private link identity without changing the parent or its
    /// directory contents. The returned entry lets the OFD pin the parent.
    pub fn tmpfile(&mut self, parent: Node, options: OpenOptions) -> Result<DirectoryEntry> {
        if !options.write || !options.directory || options.path_only || options.create {
            return Err(EINVAL);
        }
        if self.dir(parent)?.metadata.nlink == 0 {
            return Err(ENOENT);
        }
        self.writable(parent)?;
        let mode = self.new_mode(parent, S_IFREG, options.mode, options.umask)?;
        let node = self.create_inode(parent, None, mode, &[])?;
        let inode = &mut self.inodes[usize::from(node.index)];
        inode.linkable = !options.exclusive;
        Ok(DirectoryEntry {
            serial: self.last_entry,
            parent,
            node,
            name: Name::temporary(inode.metadata.ino),
        })
    }
}
