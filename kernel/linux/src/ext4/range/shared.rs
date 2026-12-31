use super::*;

impl Volume {
    /// Make exactly the requested file pages writable without allocating
    /// data blocks or extent nodes during subsequent mapped writeback.
    pub(crate) fn materialize_shared(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        pages: Range<u32>,
    ) -> Result<bool, i32> {
        self.writable()?;
        if !self.staged {
            return Err(EROFS);
        }
        let mut inode = self.inode(dev, ino)?;
        let meta = inode.metadata()?;
        if meta.mode & S_IFMT != S_IFREG || u64::from(pages.end) > block_count(meta.size) {
            return Err(EINVAL);
        }
        let old = self.map(dev, ino, &inode, meta)?;
        let initialized = |logical| matches!(old.physical(logical), Some((_, false)));
        if pages.clone().all(initialized) {
            return Ok(false);
        }

        let mut bitmap = self.block_bitmap;
        let mut map = Map::new();
        self.assign_pages(
            &mut bitmap,
            ino,
            &old,
            old.end_block().max(u64::from(pages.end)),
            |logical, before| {
                if pages.contains(&logical) {
                    Some(false)
                } else {
                    before
                }
            },
            &mut map,
        )?;
        inode.set_extent_payload(&map);
        self.state = State::Failed;
        let zeros = [0; BLOCK_SIZE];
        for logical in pages.filter(|&logical| !initialized(logical)) {
            let Some((physical, false)) = map.physical(logical) else {
                return Err(EIO);
            };
            if old.physical(logical) == Some((physical, true)) {
                dev.overwrite_data(physical, &zeros)?;
            } else {
                dev.write(physical, &zeros)?;
            }
        }
        self.finish_install(dev, ino, &inode, Some(&map), bitmap)?;
        Ok(true)
    }

    /// Write back admitted pages without replacing the extent map. A
    /// partial final page contributes only bytes below the current EOF.
    pub(crate) fn write_shared_pages(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        meta: Metadata,
        pages: impl Iterator<Item = (usize, usize)>,
        mut load: impl FnMut(usize, &mut Block),
    ) -> Result<bool, i32> {
        self.writable()?;
        if !self.staged {
            return Err(EROFS);
        }
        let inode = self.inode(dev, ino)?;
        let old = inode.metadata()?;
        if old.mode & S_IFMT != S_IFREG || old.size != meta.size {
            return Err(EINVAL);
        }
        let map = self.map(dev, ino, &inode, old)?;
        let mut changed = false;
        let mut prior = [0; BLOCK_SIZE];
        let mut next = [0; BLOCK_SIZE];
        for (offset, slot) in pages {
            if !offset.is_multiple_of(BLOCK_SIZE) || offset as u64 >= old.size {
                return Err(EINVAL);
            }
            let count = (old.size - offset as u64).min(BLOCK_BYTES) as usize;
            let logical = (offset / BLOCK_SIZE) as u32;
            load(slot, &mut next);
            match map.physical(logical) {
                Some((physical, false)) => {
                    dev.read(physical, &mut prior)?;
                    if prior[..count] != next[..count] {
                        next[count..].fill(0);
                        dev.overwrite_data(physical, &next)?;
                        changed = true;
                    }
                }
                // Read-only aliases of holes can reach this path. A
                // changed page without admission would need allocation.
                _ if next[..count].iter().any(|&byte| byte != 0) => return Err(EIO),
                _ => {}
            }
        }
        if changed {
            self.set_metadata(dev, ino, meta)?;
        }
        Ok(changed)
    }
}
