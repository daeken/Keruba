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
        #[cfg(feature = "large-root")]
        if self.cgroup_group(parent) {
            return Err(EPERM);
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

impl Vfs<'_> {
    fn exchange_entry(&self, base: Node, path: &[u8]) -> Result<(usize, DirectoryEntry, bool)> {
        let (parent, name, trailing) = self.parent_name(base, path)?;
        let slot = self.entry_index(parent, name.bytes()).ok_or(ENOENT)?;
        let entry = self.entry(slot).copied().ok_or(ENOENT)?;
        #[cfg(feature = "disk")]
        self.check_removal(entry)?;
        self.writable(entry.node)?;
        let dir = self.inode(entry.node)?.kind() == S_IFDIR;
        if trailing && !dir {
            return Err(ENOTDIR);
        }
        Ok((slot, entry, dir))
    }

    pub(super) fn check_move(&self, node: Node, mut parent: Node) -> Result<()> {
        while parent != ROOT {
            if parent == node {
                return Err(EINVAL);
            }
            let next = self.dir(parent)?.parent;
            if next == parent {
                break;
            }
            parent = next;
        }
        Ok(())
    }

    /// Exchange two live names in one serialized operation. Each slot
    /// keeps its parent and basename, so directory packing is unchanged.
    /// The serial moves with its node so only the opened aliases follow.
    pub fn exchange(
        &mut self,
        old_base: Node,
        old_path: &[u8],
        new_base: Node,
        new_path: &[u8],
    ) -> Result<Option<[DirectoryEntry; 2]>> {
        let (a, left, left_dir) = self.exchange_entry(old_base, old_path)?;
        let (b, right, right_dir) = self.exchange_entry(new_base, new_path)?;
        #[cfg(feature = "disk")]
        self.same_mount(left.parent, right.parent)?;
        #[cfg(feature = "large-root")]
        if self.cgroup_group(left.node) || self.cgroup_group(right.node) {
            return Err(EINVAL);
        }
        if left.node == right.node {
            return Ok(None);
        }
        let moving = left.parent != right.parent;
        if moving {
            #[cfg(keruba_dynamic_disk)]
            {
                let delta = i32::from(right_dir) - i32::from(left_dir);
                self.check_directory_link_growth(left.parent, delta)?;
                self.check_directory_link_growth(right.parent, -delta)?;
            }
            if left_dir {
                self.check_move(left.node, right.parent)?;
            }
            if right_dir {
                self.check_move(right.node, left.parent)?;
            }
        }
        #[cfg(feature = "disk")]
        self.reserve_exchange(&left, &right)?;
        let at_left = DirectoryEntry {
            node: right.node,
            serial: right.serial,
            ..left
        };
        let at_right = DirectoryEntry {
            node: left.node,
            serial: left.serial,
            ..right
        };
        self.set_entry(a, Some(at_left));
        self.set_entry(b, Some(at_right));
        for (entry, dir) in [(&at_left, right_dir), (&at_right, left_dir)] {
            let inode = &mut self.inodes[usize::from(entry.node.index)];
            if dir && moving {
                inode.parent = entry.parent;
            }
            inode.metadata.ctime = self.now;
            inode.changed(dir && moving);
        }
        if moving {
            let delta = i32::from(right_dir) - i32::from(left_dir);
            self.touch_dir(left.parent, delta);
            self.touch_dir(right.parent, -delta);
        } else {
            self.touch_dir(left.parent, 0);
        }
        #[cfg(feature = "disk")]
        {
            self.notify_move(left, at_right, left_dir);
            self.notify_move(right, at_left, right_dir);
        }
        Ok(Some([at_left, at_right]))
    }
}
