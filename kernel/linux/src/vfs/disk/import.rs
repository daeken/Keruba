//! Read a complete namespace before dirtying a writable disk. Directory
//! traversal is iterative. Neither nesting nor the number of hard links can
//! increase the kernel stack bound.
use super::*;

impl Vfs<'_> {
    pub fn mount_ext4(&mut self, root: Node, dev: &mut dyn Device, readonly: bool) -> Result<()> {
        self.import_volume::<false>(root, dev, readonly)
    }

    /// Import names, symlinks and inode metadata. The guest loads ordinary
    /// file bytes only when an operation actually needs them.
    pub fn mount_ext4_cached(
        &mut self,
        root: Node,
        dev: &mut dyn Device,
        readonly: bool,
    ) -> Result<()> {
        self.import_volume::<true>(root, dev, readonly)
    }

    fn import_volume<const DEMAND: bool>(
        &mut self,
        root: Node,
        dev: &mut dyn Device,
        readonly: bool,
    ) -> Result<()> {
        let covered = *self.dir(root)?;
        if self.disk.is_some()
            || root.special()
            || self.proc_root == Some(root)
            || self.on_tmpfs(root)
            || self.has_children(root)
            || covered.refs != 0
            || covered.metadata.nlink == 0
        {
            return Err(EBUSY);
        }
        let previous = self.last_entry;
        let mut placements = Placements::EMPTY;
        let volume = match Volume::mount_with(dev, readonly, |volume, source| {
            self.import_tree::<DEMAND>(root, volume, source, &mut placements)
        }) {
            Ok(volume) => volume,
            Err(e) => {
                self.drop_cached(root, covered);
                self.last_entry = previous;
                return Err(e);
            }
        };
        self.disk = Some(Mount {
            demand: DEMAND,
            placements,
            root,
            covered,
            volume,
            readonly,
            failed: false,
            deletes: [None; MAX_INODES],
        });
        Ok(())
    }

    pub(super) fn drop_cached(&mut self, root: Node, covered: Inode) {
        for slot in &mut self.entries[..MAX_DIRENTS] {
            if slot.is_some_and(|e| self.inodes[usize::from(e.parent.index)].backing.is_some()) {
                *slot = None;
            }
        }
        for (i, x) in self.inodes[..MAX_INODES].iter_mut().enumerate() {
            if x.backing.is_some() {
                if x.kind() == S_IFREG {
                    self.pages.resize(i, 0)
                }
                self.disk_attrs[i] = None;
                *x = Inode {
                    generation: x.generation,
                    ..Inode::EMPTY
                };
            }
        }
        self.inodes[usize::from(root.index)] = covered;
    }

    fn import_tree<const DEMAND: bool>(
        &mut self,
        root: Node,
        vol: &Volume,
        dev: &mut dyn Device,
        placements: &mut Placements,
    ) -> Result<()> {
        let parent = self.dir(root)?.parent;
        self.import_inode::<DEMAND>(vol, dev, placements, ROOT_INO, root, parent)?;
        let mut scanned = [false; MAX_INODES];
        let mut links = [0u32; MAX_INODES];
        while let Some(index) = self.inodes[..MAX_INODES]
            .iter()
            .enumerate()
            .position(|(i, x)| x.backing.is_some() && x.kind() == S_IFDIR && !scanned[i])
        {
            scanned[index] = true;
            let d = self.inodes[index];
            let current = Node::new(index as u16, d.generation);
            let ino = d.metadata.ino as u32;
            let up = if current == root {
                ROOT_INO
            } else {
                self.dir(d.parent)?.metadata.ino as u32
            };
            let mut block = [0; BLOCK_SIZE];
            let mut position = 0usize;
            links[index] = 2;
            // The volume validates any index root before we enumerate its leaves.
            if d.metadata.size > u64::from(vol.blocks()) * BLOCK_SIZE as u64 {
                return Err(EIO);
            }
            for offset in (0..d.metadata.size).step_by(BLOCK_SIZE) {
                let limit = vol.read_directory_block(dev, ino, offset, &mut block)?;
                dir::decode(&block, limit, |id, tag, name| {
                    position += 1;
                    if position <= 2 {
                        let (target, expected) = if position == 1 {
                            (ino, &b"."[..])
                        } else {
                            (up, &b".."[..])
                        };
                        return if id == target && name == expected && matches!(tag, 0 | 2) {
                            Ok(())
                        } else {
                            Err(EIO)
                        };
                    }
                    if id < FIRST_INO
                        || id > vol.inodes()
                        || matches!(name, b"." | b"..")
                        || self.child(current, name).is_some()
                    {
                        return Err(EIO);
                    }
                    let target = if let Some(existing) = self.by_number(id) {
                        if self.inode(existing)?.kind() == S_IFDIR {
                            return Err(EIO);
                        }
                        existing
                    } else {
                        let i = self.inodes[..MAX_INODES]
                            .iter()
                            .position(|x| x.metadata.mode == 0 && x.generation < u32::MAX)
                            .ok_or(ENOSPC)?;
                        let new = Node::new(i as u16, self.inodes[i].generation + 1);
                        self.import_inode::<DEMAND>(vol, dev, placements, id, new, current)?;
                        new
                    };
                    let kind = self.inode(target)?.kind();
                    if tag != 0 && tag != dir::tag(kind)? {
                        return Err(EIO);
                    }
                    let slot = self.entries[..MAX_DIRENTS]
                        .iter()
                        .position(Option::is_none)
                        .ok_or(ENOSPC)?;
                    self.last_entry = self.last_entry.checked_add(1).ok_or(EOVERFLOW)?;
                    self.entries[slot] = Some(DirectoryEntry {
                        parent: current,
                        node: target,
                        name: Name::new(name)?,
                        serial: self.last_entry,
                    });
                    if kind == S_IFDIR {
                        links[index] += 1;
                    } else {
                        links[usize::from(target.index)] += 1;
                    }
                    Ok(())
                })?;
                if position < 2 {
                    return Err(EIO);
                }
            }
        }
        for (i, x) in self.inodes[..MAX_INODES].iter().enumerate() {
            if x.backing.is_some() && links[i] != x.metadata.nlink {
                return Err(EIO);
            }
        }
        // An allocated unreachable inode would make our cached free space
        // and any later allocation decisions inconsistent with the bitmap.
        for ino in FIRST_INO..=vol.inodes() {
            if vol.inode_allocated(ino) && self.by_number(ino).is_none() {
                return Err(EIO);
            }
        }
        Ok(())
    }

    fn import_inode<const DEMAND: bool>(
        &mut self,
        vol: &Volume,
        dev: &mut dyn Device,
        placements: &mut Placements,
        ino: u32,
        node: Node,
        parent: Node,
    ) -> Result<()> {
        let (meta, sectors, attrs) = vol.cached_inode(dev, ino)?;
        let time = |ts: ext4::Time| Timespec {
            sec: ts.sec,
            nsec: ts.nsec,
        };
        let metadata = Stat {
            ino: u64::from(ino),
            mode: u32::from(meta.mode),
            nlink: u32::from(meta.links),
            size: meta.size,
            uid: meta.uid,
            gid: meta.gid,
            atime: time(meta.atime),
            mtime: time(meta.mtime),
            ctime: time(meta.ctime),
            ..Stat::default()
        };
        let i = usize::from(node.index);
        let kind = metadata.mode & S_IFMT;
        let data = if kind == S_IFDIR || (DEMAND && kind == S_IFREG) {
            Extent::EMPTY
        } else {
            let len = usize::try_from(meta.size).map_err(|_| ENOSPC)?;
            let start = self.find_gap(len, None)?;
            let out = &mut self.ram[start..start + len];
            if vol.read(dev, ino, 0, out)? != len {
                return Err(EIO);
            }
            if kind == S_IFLNK {
                validate_path(out)?
            }
            Extent {
                start,
                len,
                capacity: len,
            }
        };
        self.disk_attrs[i] = attrs;
        self.inodes[i] = Inode {
            generation: node.generation.get(),
            parent,
            metadata,
            refs: 0,
            linkable: false,
            data,
            backing: Some(Backing::persisted(sectors, capacity::Layout::EMPTY, false)),
            tmpfs: false,
        };
        if kind == S_IFREG {
            self.pages.resize(i, data.len);
        }
        let mut layout = capacity::Layout::EMPTY;
        let unwritten = placements.observe(vol, dev, ino, |first, n| {
            layout.add_extent(n);
            if kind == S_IFREG {
                let start = first as usize * BLOCK_SIZE;
                let end = (first as usize + n as usize) * BLOCK_SIZE;
                if start < data.len {
                    self.pages.write(i, start, end.min(data.len))
                }
            }
            Ok(())
        })?;
        self.inodes[i].backing = Some(Backing::persisted(sectors, layout, unwritten));
        Ok(())
    }
}
