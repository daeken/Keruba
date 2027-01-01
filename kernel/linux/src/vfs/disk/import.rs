//! Read a complete namespace before dirtying a writable disk. Directory
//! traversal is iterative. Neither nesting nor the number of hard links can
//! increase the kernel stack bound.
use super::*;

struct Import<'a> {
    volume: &'a Volume,
    device: &'a mut dyn Device,
    placements: &'a mut Placements,
    // With an initially empty RAM arena, place imported content at the
    // end of the previous extent instead of sorting extents for every name.
    packed: Option<usize>,
}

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
        #[cfg(keruba_dynamic_disk)]
        let mut numbers = DiskNumbers::default();
        #[cfg(keruba_dynamic_disk)]
        let mut deletes = dynamic::vec::Vec::new();
        let volume = match Volume::mount_with(dev, readonly, |volume, source| {
            #[cfg(keruba_dynamic_disk)]
            {
                numbers.init(volume.inodes())?;
                // Last close cannot fail. Only inodes persisted in the last
                // committed volume can require a removal during writeback.
                let live = (volume.inodes() - volume.free_inodes()) as usize;
                dynamic::reserve(&mut deletes, live)?;
            }
            self.import_tree::<DEMAND>(
                root,
                volume,
                source,
                &mut placements,
                #[cfg(keruba_dynamic_disk)]
                &mut numbers,
            )
        }) {
            Ok(volume) => volume,
            Err(e) => {
                self.drop_cached(root, covered);
                self.last_entry = previous;
                return Err(e);
            }
        };
        placements.seal();
        self.disk = Some(Mount {
            demand: DEMAND,
            placements,
            root,
            covered,
            volume,
            readonly,
            failed: false,
            #[cfg(not(keruba_dynamic_disk))]
            deletes: [None; MAX_INODES],
            #[cfg(keruba_dynamic_disk)]
            deletes,
            #[cfg(keruba_dynamic_disk)]
            numbers,
        });
        Ok(())
    }

    pub(super) fn drop_cached(&mut self, root: Node, covered: Inode) {
        for slot in 0..self.entry_index_bound() {
            if self
                .entry(slot)
                .is_some_and(|e| self.inodes[usize::from(e.parent.index)].backing.is_some())
            {
                self.set_entry(slot, None);
            }
        }
        for i in 0..self.inode_index_bound() {
            let Some(x) = self.inodes.get(i) else {
                continue;
            };
            if x.backing.is_some() {
                if x.kind() == S_IFREG {
                    self.pages.resize(i, 0)
                }
                #[cfg(not(keruba_dynamic_disk))]
                let generation = x.generation;
                *self.disk_attr_mut(i) = None;
                #[cfg(keruba_dynamic_disk)]
                if i != usize::from(root.index) {
                    self.inodes.reclaim(i);
                }
                #[cfg(not(keruba_dynamic_disk))]
                self.set_inode(
                    i,
                    Inode {
                        generation,
                        ..Inode::EMPTY
                    },
                );
            }
        }
        self.set_inode(usize::from(root.index), covered);
    }

    fn import_tree<const DEMAND: bool>(
        &mut self,
        root: Node,
        vol: &Volume,
        dev: &mut dyn Device,
        placements: &mut Placements,
        #[cfg(keruba_dynamic_disk)] numbers: &mut DiskNumbers,
    ) -> Result<()> {
        let mut import = Import {
            volume: vol,
            device: dev,
            placements,
            packed: self.resident_extent_indices().next().is_none().then_some(0),
        };
        let parent = self.dir(root)?.parent;
        self.import_inode::<DEMAND>(&mut import, ROOT_INO, root, parent)?;
        #[cfg(all(feature = "large-root", not(keruba_dynamic_ram)))]
        let mut numbers = [0u16; ext4::MAX_INODES as usize];
        #[cfg(keruba_dynamic_disk)]
        let (mut directories, mut links) = {
            numbers.import(ROOT_INO, root.index)?;
            let mut directories = dynamic::vec::Vec::new();
            dynamic::reserve(&mut directories, 1)?;
            directories.push(root.index);
            let mut links = dynamic::vec::Vec::new();
            // Link counts are keyed by the local VFS slot. A single file
            // in the last block group needs just one ordinary slot.
            dynamic::reserve(&mut links, root.index + 1)?;
            links.resize(root.index + 1, 0u32);
            (directories, links)
        };
        #[cfg(not(keruba_dynamic_disk))]
        let (mut directories, mut links) = {
            let mut directories = [0; MAX_INODES];
            directories[0] = root.index;
            (directories, [0u32; MAX_INODES])
        };
        let mut pending = 1;
        let mut scanned = 0;
        #[cfg(not(keruba_dynamic_disk))]
        let (mut next_inode, mut next_entry) = (0, 0);
        let mut reachable = 0;
        #[cfg(keruba_fixed_server)]
        let mut names = [0u16; MAX_DIRENTS];
        while scanned < pending {
            let index = usize::from(directories[scanned]);
            scanned += 1;
            let d = self.inodes[index];
            let current = Node::new(index as InodeIndex, d.generation);
            let ino = d.metadata.ino as u32;
            let up = if current == root {
                ROOT_INO
            } else {
                self.dir(d.parent)?.metadata.ino as u32
            };
            let mut block = [0; BLOCK_SIZE];
            let mut position = 0usize;
            let link_index = index;
            links[link_index] = 2;
            // The volume validates any index root before we enumerate its leaves.
            if d.metadata.size > u64::from(vol.blocks()) * BLOCK_SIZE as u64 {
                return Err(EIO);
            }
            for offset in (0..d.metadata.size).step_by(BLOCK_SIZE) {
                let limit = vol.read_directory_block(import.device, ino, offset, &mut block)?;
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
                        || (!cfg!(keruba_fixed_server) && self.child(current, name).is_some())
                    {
                        return Err(EIO);
                    }
                    #[cfg(all(feature = "large-root", not(keruba_dynamic_ram)))]
                    let known = numbers[id as usize - 1].checked_sub(1).map(usize::from);
                    #[cfg(keruba_dynamic_disk)]
                    let known = numbers.lookup(id);
                    #[cfg(not(any(feature = "large-root", keruba_dynamic_disk)))]
                    let known = self.inodes[..MAX_INODES]
                        .iter()
                        .position(|i| i.backing.is_some() && i.metadata.ino == u64::from(id));
                    let target = if let Some(i) = known {
                        let existing = Node::new(i as InodeIndex, self.inodes[i].generation);
                        if self.inode(existing)?.kind() == S_IFDIR {
                            return Err(EIO);
                        }
                        existing
                    } else {
                        #[cfg(keruba_dynamic_disk)]
                        let (_, new) = self.vacant_inode()?;
                        #[cfg(not(keruba_dynamic_disk))]
                        let new = {
                            let i = self.inodes[next_inode..MAX_INODES]
                                .iter()
                                .position(|x| x.metadata.mode == 0 && x.generation < u32::MAX)
                                .map(|offset| next_inode + offset)
                                .ok_or(ENOSPC)?;
                            next_inode = i + 1;
                            Node::new(i as InodeIndex, self.inodes[i].generation + 1)
                        };
                        self.import_inode::<DEMAND>(&mut import, id, new, current)?;
                        #[cfg(all(feature = "large-root", not(keruba_dynamic_ram)))]
                        {
                            numbers[id as usize - 1] = new.index + 1;
                        }
                        #[cfg(keruba_dynamic_disk)]
                        {
                            numbers.import(id, new.index)?;
                            if new.index >= links.len() {
                                let extra = new.index + 1 - links.len();
                                dynamic::reserve(&mut links, extra)?;
                                links.resize(new.index + 1, 0);
                            }
                        }
                        reachable += 1;
                        if self.inode(new)?.kind() == S_IFDIR {
                            #[cfg(keruba_dynamic_disk)]
                            {
                                dynamic::reserve(&mut directories, 1)?;
                                directories.push(new.index);
                            }
                            #[cfg(not(keruba_dynamic_disk))]
                            {
                                directories[pending] = new.index;
                            }
                            pending += 1;
                        }
                        new
                    };
                    let kind = self.inode(target)?.kind();
                    if tag != 0 && tag != dir::tag(kind)? {
                        return Err(EIO);
                    }
                    #[cfg(keruba_dynamic_disk)]
                    let slot = self.entries.reserve_slot()?;
                    #[cfg(not(keruba_dynamic_disk))]
                    let slot = {
                        let slot = self.entries[next_entry..MAX_DIRENTS]
                            .iter()
                            .position(Option::is_none)
                            .map(|offset| next_entry + offset)
                            .ok_or(ENOSPC)?;
                        next_entry = slot + 1;
                        slot
                    };
                    self.last_entry = self.last_entry.checked_add(1).ok_or(EOVERFLOW)?;
                    self.set_entry(
                        slot,
                        Some(DirectoryEntry {
                            parent: current,
                            node: target,
                            name: Name::new(name)?,
                            serial: self.last_entry,
                        }),
                    );
                    if kind == S_IFDIR {
                        links[link_index] += 1;
                    } else {
                        let target_link = usize::from(target.index);
                        links[target_link] += 1;
                    }
                    Ok(())
                })?;
                if position < 2 {
                    return Err(EIO);
                }
            }
            #[cfg(keruba_fixed_server)]
            self.check_imported_names(current, &mut names)?;
        }
        for (index, inode) in self.ordinary_inodes() {
            if inode.backing.is_some() {
                if links[index] != inode.metadata.nlink {
                    return Err(EIO);
                }
            }
        }
        // Each distinct nonreserved inode visited above had to be allocated.
        // The validated bitmap count therefore also rules out unreachable
        // allocations. The reserved prefix includes the root and journal.
        if reachable != vol.inodes() - (FIRST_INO - 1) - vol.free_inodes() {
            return Err(EIO);
        }
        Ok(())
    }

    /// Validate names before publishing the mount. Sort slot IDs for each
    /// directory so a wide directory does not require one scan per entry.
    #[cfg(keruba_fixed_server)]
    fn check_imported_names(&self, parent: Node, scratch: &mut [u16; MAX_DIRENTS]) -> Result<()> {
        let mut count = 0;
        for slot in self.regular_entry_slots_from(parent, 0) {
            scratch[count] = slot as u16;
            count += 1;
        }
        let slots = &mut scratch[..count];
        let name = |slot: u16| {
            self.entries[usize::from(slot)]
                .as_ref()
                .expect("imported directory entry")
                .name
                .bytes()
        };
        slots.sort_unstable_by(|a, b| name(*a).cmp(name(*b)));
        if slots.windows(2).any(|pair| name(pair[0]) == name(pair[1])) {
            return Err(EIO);
        }
        Ok(())
    }

    fn import_inode<const DEMAND: bool>(
        &mut self,
        import: &mut Import<'_>,
        ino: u32,
        node: Node,
        parent: Node,
    ) -> Result<()> {
        let vol = import.volume;
        let (meta, sectors, attrs) = vol.cached_inode(import.device, ino)?;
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
        #[cfg(keruba_dynamic_disk)]
        let mut heap = None;
        #[cfg(keruba_dynamic_disk)]
        let heap_backed = self.heap_memory.is_some();
        #[cfg(not(keruba_dynamic_disk))]
        let heap_backed = false;
        let data = if kind == S_IFDIR || (DEMAND && kind == S_IFREG) {
            Extent::EMPTY
        } else {
            let len = usize::try_from(meta.size).map_err(|_| ENOSPC)?;
            let start = if heap_backed {
                #[cfg(keruba_dynamic_disk)]
                {
                    if self.inodes.disk_bytes_held() + len > self.ext4_cache_capacity() {
                        return Err(ENOSPC);
                    }
                    heap = Some(HeapFile::zeroed(len)?);
                }
                0
            } else if let Some(start) = import.packed {
                let end = start
                    .checked_add(len)
                    .filter(|&n| n <= self.ram.len())
                    .ok_or(ENOSPC)?;
                import.packed = Some(end);
                start
            } else {
                self.find_gap(len, None)?
            };
            #[cfg(keruba_dynamic_disk)]
            let out = heap
                .as_mut()
                .map_or_else(|| &mut self.ram[start..start + len], HeapFile::dense_mut);
            #[cfg(not(keruba_dynamic_disk))]
            let out = &mut self.ram[start..start + len];
            if vol.read(import.device, ino, 0, out)? != len {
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
        #[cfg(keruba_dynamic_disk)]
        if kind == S_IFREG {
            self.pages.prepare(i, data.len)?;
        }
        let inode = Inode {
            generation: node.generation.get(),
            parent,
            metadata,
            refs: 0,
            linkable: false,
            data,
            memfd_seals: None,
            #[cfg(all(keruba_dynamic_disk, any(keruba_file_alias, test)))]
            shared_pins: 0,
            backing: Some(Backing::persisted(sectors, capacity::Layout::EMPTY, false)),
            tmpfs: None,
            #[cfg(keruba_dynamic_disk)]
            directory_slot: self.inodes.get(i).and_then(|inode| inode.directory_slot),
            #[cfg(feature = "large-root")]
            cgroup_field: None,
        };
        #[cfg(keruba_dynamic_disk)]
        if self.inodes.get(i).is_none() {
            self.publish_inode(i, inode);
        } else {
            self.set_inode(i, inode);
        }
        #[cfg(not(keruba_dynamic_disk))]
        self.set_inode(i, inode);
        *self.disk_attr_mut(i) = attrs;
        #[cfg(keruba_dynamic_disk)]
        if let Some(heap) = heap {
            *self.inodes.contents_mut(i) = heap;
        }
        if kind == S_IFREG {
            self.pages.resize(i, data.len);
        }
        let mut layout = capacity::Layout::EMPTY;
        let unwritten = import
            .placements
            .observe(vol, import.device, ino, |first, n| {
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

#[cfg(all(test, keruba_fixed_server))]
mod tests {
    use super::*;
    use std::format;

    #[test]
    fn server_directory_checks_all_names_and_high_slots() {
        let mut fs = Vfs::new(&mut []);
        let index = MAX_INODES - 1;
        let parent = Node::new(index as u16, 1);
        fs.inodes[index] = Inode {
            generation: 1,
            metadata: Stat {
                mode: S_IFDIR | 0o755,
                ..Stat::default()
            },
            ..Inode::EMPTY
        };
        let child = Node::new(index as u16 - 1, 1);
        fs.inodes[index - 1] = Inode {
            generation: 1,
            metadata: Stat {
                mode: S_IFREG | 0o644,
                ..Stat::default()
            },
            ..Inode::EMPTY
        };
        for slot in 0..MAX_DIRENTS {
            let name = format!("entry-{:05}", slot * 37 % MAX_DIRENTS);
            fs.set_entry(
                slot,
                Some(DirectoryEntry {
                    parent,
                    node: child,
                    name: Name::new(name.as_bytes()).unwrap(),
                    serial: slot as u64 + 1,
                }),
            );
        }
        let mut slots = [0; MAX_DIRENTS];
        assert_eq!(fs.check_imported_names(parent, &mut slots), Ok(()));
        let last = fs
            .next_dirent(parent, (MAX_DIRENTS + 1) as u64)
            .unwrap()
            .unwrap();
        assert_eq!(last.name, b"entry-59963");
        let mut last_entry = fs.entries[MAX_DIRENTS - 1].unwrap();
        last_entry.name = fs.entries[0].unwrap().name;
        fs.set_entry(MAX_DIRENTS - 1, Some(last_entry));
        assert_eq!(fs.check_imported_names(parent, &mut slots), Err(EIO));
    }
}
