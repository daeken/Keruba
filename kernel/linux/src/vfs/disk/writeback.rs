//! Stage a consistent set of inode, name and bitmap changes in caller-owned
//! RAM. A preparation error is retryable. A failed transfer to media leaves
//! this mount failed and the filesystem unclean for offline repair.
use super::*;
use batch::Batch;

const RECORD: usize = (8 + NAME_MAX).next_multiple_of(4);
const DIR_BYTES: usize =
    ((MAX_DIRENTS + 2) * RECORD).div_ceil(BLOCK_SIZE - 12 - RECORD) * BLOCK_SIZE;

impl Stat {
    pub(super) fn ext4_metadata(self) -> Result<Metadata> {
        let time = |ts: Timespec| ext4::Time {
            sec: ts.sec,
            nsec: ts.nsec,
        };
        Ok(Metadata {
            mode: self.mode as u16,
            uid: self.uid,
            gid: self.gid,
            // Zero-link inodes reaching writeback are held by a descriptor.
            // The final step encodes them as members of the orphan chain.
            links: self.nlink.max(1).try_into().map_err(|_| EOVERFLOW)?,
            size: self.size,
            atime: time(self.atime),
            mtime: time(self.mtime),
            ctime: time(self.ctime),
        })
    }
}

impl Mount {
    pub(super) fn commit(
        &mut self,
        batch: Batch<'_>,
        mut volume: Volume,
        mut placements: Placements,
    ) -> Result<()> {
        match batch.publish(&mut volume) {
            Ok(()) => {}
            Err(ext4::PublishError::LogFull) => return Err(ENOSPC),
            Err(ext4::PublishError::Failed(error)) => {
                self.failed = true;
                return Err(error);
            }
        }
        placements.seal();
        self.volume = volume;
        self.placements = placements;
        Ok(())
    }
}

impl Vfs<'_> {
    pub fn sync_ext4(&mut self, dev: &mut dyn Device, staging: &mut [Block]) -> Result<()> {
        let Some(mount) = self.disk.as_mut() else {
            return Ok(());
        };
        if mount.failed {
            return Err(EIO);
        }
        if mount.readonly {
            return Ok(());
        }
        if cfg!(feature = "large-root")
            && mount.deletes.iter().all(Option::is_none)
            && self.inodes[..MAX_INODES]
                .iter()
                .all(|i| !i.backing.is_some_and(|b| b.dirty))
        {
            let result = mount.volume.sync(dev);
            mount.failed = result.is_err();
            return result;
        }
        self.writeback(dev, staging)
    }

    pub fn umount_ext4(
        &mut self,
        root: Node,
        dev: &mut dyn Device,
        staging: &mut [Block],
    ) -> Result<()> {
        if self.ext4_root() != Some(root) {
            return Err(EINVAL);
        }
        if root == ROOT
            || self.proc_root.is_some_and(|n| self.on_ext4(n))
            || self.tmpfs_mounts().any(|m| {
                m.covered
                    .is_some_and(|covered| self.directory_within(covered, root))
            })
            || self
                .inodes
                .iter()
                .any(|i| i.backing.is_some() && i.refs != 0)
        {
            return Err(EBUSY);
        }
        self.finish_ext4(dev, staging)?;
        let mount = self.disk.take().expect("checked mount");
        self.notifications[0]
            .unmount(|node| self.inodes[usize::from(node.index)].backing.is_some());
        self.drop_cached(root, mount.covered);
        Ok(())
    }

    /// Call after task teardown at shutdown, reference checks on unmount,
    /// or checks for writers and unlinked inodes on read-only remount.
    /// The clean flag is a separate durability step.
    pub fn finish_ext4(&mut self, dev: &mut dyn Device, staging: &mut [Block]) -> Result<()> {
        #[cfg(keruba_shared)]
        if self.has_pinned_ext4() {
            return Err(EBUSY);
        }
        self.sync_ext4(dev, staging)?;
        if let Some(mount) = self.disk.as_mut()
            && !mount.readonly
        {
            if let Err(e) = mount.volume.finish(dev) {
                mount.failed = true;
                return Err(e);
            }
            mount.readonly = true;
        }
        Ok(())
    }

    pub(super) fn stage_held(&self, volume: &mut Volume, dev: &mut dyn Device) -> Result<()> {
        let mut live = [0; ext4::MAX_ORPHANS];
        let mut count = 0;
        for inode in self.inodes.iter().filter(|i| i.held_on_disk()) {
            if inode.refs == 0 {
                return Err(EIO);
            }
            *live.get_mut(count).ok_or(ENOSPC)? = inode.metadata.ino as u32;
            count += 1;
        }
        volume.pack_held(dev, &live[..count])
    }

    #[cfg_attr(feature = "large-root", inline(never))]
    fn writeback(&mut self, dev: &mut dyn Device, staging: &mut [Block]) -> Result<()> {
        let mount = self.disk.as_ref().ok_or(EIO)?;
        let (mut volume, ordered) = mount.volume.stage();
        let mut batch = Batch::new(dev, staging, ordered);
        volume.unpack_held(&mut batch)?;
        for &(ino, _) in mount.deletes.iter().flatten() {
            volume.remove(&mut batch, ino)?;
        }
        let mut saved = [None; MAX_INODES];
        let mut placements = Placements::EMPTY;
        for inode in &self.inodes[..MAX_INODES] {
            if inode.needs_disk_entry() && inode.backing.is_some_and(|b| !b.contents) {
                placements.retain(&mount.placements, inode.metadata.ino as u32);
            }
        }
        // Shrink before growing other files, then assign new inodes. All
        // directory targets already have their final inode numbers in RAM.
        for pass in 0..3 {
            for (i, inode) in self.inodes[..MAX_INODES].iter().enumerate() {
                let Some(b) = inode.backing else { continue };
                if !b.dirty || !inode.needs_disk_entry() {
                    continue;
                }
                if pass != self.allocation_phase(i, b, None) {
                    continue;
                }
                let size = self.write_inode(i, b, mount.root, &mut volume, &mut batch)?;
                let ino = inode.metadata.ino as u32;
                if b.attrs_changed {
                    let attrs = self.disk_attrs[i].as_ref().ok_or(EIO)?;
                    volume.set_attributes(&mut batch, ino, attrs)?;
                }
                let sectors = volume.allocated_sectors(&mut batch, ino)?;
                let mut layout = b.layout;
                let mut unwritten = b.unwritten;
                if b.contents {
                    layout = capacity::Layout::EMPTY;
                    unwritten = placements.observe(&volume, &mut batch, ino, |_, count| {
                        layout.add_extent(count);
                        Ok(())
                    })?;
                }
                saved[i] = Some((size, Backing::persisted(sectors, layout, unwritten)));
            }
        }
        self.stage_held(&mut volume, &mut batch)?;
        volume.sync(&mut batch)?;
        let mount = self.disk.as_mut().ok_or(EIO)?;
        mount.commit(batch, volume, placements)?;
        mount.deletes.fill(None);
        for (inode, update) in self.inodes.iter_mut().zip(saved) {
            if let Some((size, backing)) = update {
                inode.metadata.size = size;
                inode.backing = Some(backing);
            }
        }
        Ok(())
    }

    fn write_inode(
        &self,
        i: usize,
        b: Backing,
        root: Node,
        volume: &mut Volume,
        dev: &mut dyn Device,
    ) -> Result<u64> {
        let inode = &self.inodes[i];
        let stat = inode.metadata;
        let ino = stat.ino as u32;
        let meta = stat.ext4_metadata()?;
        if b.on_disk && !b.contents {
            volume.set_metadata(dev, ino, meta)?;
            return Ok(meta.size);
        }
        if inode.kind() == S_IFDIR {
            return self.write_directory(i, root, volume, dev, b.on_disk, meta);
        }
        let data = self.data(inode);
        let data_page = |page: u32| self.pages.initialized(i, page as usize);
        if b.on_disk {
            volume.replace_with_blocks(dev, ino, meta, data, data_page)?;
        } else {
            volume.create_at_with_blocks(dev, ino, meta, data, data_page)?;
        }
        Ok(meta.size)
    }

    // Reserve the maximum directory's scratch on the directory path only.
    #[cfg_attr(feature = "large-root", inline(never))]
    fn write_directory(
        &self,
        i: usize,
        root: Node,
        volume: &mut Volume,
        dev: &mut dyn Device,
        on_disk: bool,
        meta: Metadata,
    ) -> Result<u64> {
        #[cfg(feature = "server-root")]
        {
            const SMALL_DIR_BYTES: usize = 128 * 1024;
            let node = Node::new(i as u16, self.inodes[i].generation);
            if self.disk_directory_size(node) <= SMALL_DIR_BYTES as u64 {
                return self
                    .encode_disk_directory::<SMALL_DIR_BYTES>(i, root, volume, dev, on_disk, meta);
            }
        }
        self.encode_disk_directory::<DIR_BYTES>(i, root, volume, dev, on_disk, meta)
    }

    // Keep the large scratch space off the stack when the short path is used.
    #[cfg_attr(feature = "server-root", inline(never))]
    fn encode_disk_directory<const BYTES: usize>(
        &self,
        i: usize,
        root: Node,
        volume: &mut Volume,
        dev: &mut dyn Device,
        on_disk: bool,
        mut meta: Metadata,
    ) -> Result<u64> {
        let inode = &self.inodes[i];
        let ino = inode.metadata.ino as u32;
        let node = Node::new(i as u16, inode.generation);
        let parent = if node == root {
            ROOT_INO
        } else {
            self.dir(inode.parent)?.metadata.ino as u32
        };
        let mut directory = [0; BYTES];
        let len = dir::encode(
            ino,
            parent,
            self.disk_children(node),
            volume.dir_limit(),
            &mut directory,
        )?;
        meta.size = len as u64;
        if on_disk {
            volume.replace(dev, ino, meta, &directory[..len])?;
        } else {
            volume.create_at(dev, ino, meta, &directory[..len])?;
        }
        Ok(meta.size)
    }
}
