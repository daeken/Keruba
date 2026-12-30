//! Inline user attributes share the inode's lifetime and writeback batch.
//! No file-data allocation or directory rewrite is needed for an edit.
use super::*;
use ext4::Attributes;

const ENODATA: i32 = 61;
const EOPNOTSUPP: i32 = 95;

impl Vfs<'_> {
    pub(in crate::vfs) fn new_disk_attrs(&self, kind: u32) -> Option<Attributes> {
        if !matches!(kind, S_IFREG | S_IFDIR) {
            return None;
        }
        self.disk.as_ref()?.volume.new_attributes()
    }

    fn attr_index(&self, node: Node, writing: bool) -> Result<usize> {
        let i = self.inode_index(node)?;
        if self.inodes[i].backing.is_none() {
            return Err(EOPNOTSUPP);
        }
        if writing {
            self.writable(node)?;
        }
        if self.inodes[i].kind() == S_IFLNK {
            return Err(if writing { EPERM } else { ENODATA });
        }
        Ok(i)
    }

    pub fn getxattr(&self, node: Node, name: &[u8], out: &mut [u8]) -> Result<usize> {
        let i = self.attr_index(node, false)?;
        let value = self.disk_attrs[i].as_ref().ok_or(EOPNOTSUPP)?.get(name)?;
        if !out.is_empty() {
            out.get_mut(..value.len())
                .ok_or(ERANGE)?
                .copy_from_slice(value);
        }
        Ok(value.len())
    }

    pub fn listxattr(&self, node: Node, out: &mut [u8]) -> Result<usize> {
        let i = self.inode_index(node)?;
        if self.inodes[i].backing.is_none() {
            return Err(EOPNOTSUPP);
        }
        match self.disk_attrs[i].as_ref() {
            Some(attrs) => attrs.list(out),
            None => Ok(0),
        }
    }

    pub fn setxattr(&mut self, node: Node, name: &[u8], value: &[u8], flags: u32) -> Result<()> {
        self.change_attr(node, |attrs| attrs.set(name, value, flags))
    }

    pub fn removexattr(&mut self, node: Node, name: &[u8]) -> Result<()> {
        self.change_attr(node, |attrs| attrs.remove(name))
    }

    fn change_attr(
        &mut self,
        node: Node,
        edit: impl FnOnce(&mut Attributes) -> Result<()>,
    ) -> Result<()> {
        let i = self.attr_index(node, true)?;
        edit(self.disk_attrs[i].as_mut().ok_or(EOPNOTSUPP)?)?;
        let inode = &mut self.inodes[i];
        inode.metadata.ctime = self.now;
        inode.changed(false);
        inode
            .backing
            .as_mut()
            .expect("checked disk inode")
            .attrs_changed = true;
        Ok(())
    }
}
