use super::*;

impl Volume {
    /// Make exactly the requested file pages writable without allocating
    /// data blocks or extent nodes during subsequent mapped writeback.
    pub(crate) fn materialize_shared<D: Device>(
        &mut self,
        dev: &mut D,
        ino: u32,
        pages: Range<u32>,
        #[cfg(keruba_dynamic_disk)] mut prepare_zero: impl FnMut(&mut D, u32) -> Result<(), i32>,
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

        let mut bitmap = self.copy_block_bitmap()?;
        let mut map = Map::new();
        self.assign_pages(
            &mut bitmap,
            ino,
            &old,
            old.end_block().max(u64::from(pages.end)),
            pages.clone(),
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
            let unwritten = old.physical(logical) == Some((physical, true));
            #[cfg(keruba_dynamic_disk)]
            if unwritten || !super::super::bit_set(&self.block_bitmap, physical) {
                // No initialized byte in the old file reads this block.
                // A reused old extent node still needs ordinary staging.
                prepare_zero(dev, physical)?;
                continue;
            }
            if unwritten {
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
        let page = |offset: usize| {
            if !offset.is_multiple_of(BLOCK_SIZE) || offset as u64 >= old.size {
                return Err(EINVAL);
            }
            let count = (old.size - offset as u64).min(BLOCK_BYTES) as usize;
            let logical = (offset / BLOCK_SIZE) as u32;
            let physical = map
                .physical(logical)
                .and_then(|(block, unwritten)| (!unwritten).then_some(block));
            Ok((count, physical))
        };
        // Server reads use a 64 KiB bounce buffer. Keep other profiles at
        // the original one-page comparison window.
        const READ_PAGES: usize = if cfg!(feature = "server-root") { 16 } else { 1 };
        let mut prior = [[0; BLOCK_SIZE]; READ_PAGES];
        let mut group = [(0, 0); READ_PAGES];
        let mut next = [0; BLOCK_SIZE];
        let mut changed = false;
        let mut pages = pages.peekable();
        while let Some((offset, slot)) = pages.next() {
            let (count, physical) = page(offset)?;
            load(slot, &mut next);
            let Some(first) = physical else {
                // Read-only aliases of holes can reach this path. A
                // changed page without admission would need allocation.
                if next[..count].iter().any(|&byte| byte != 0) {
                    return Err(EIO);
                }
                continue;
            };
            group[0] = (count, slot);
            let mut used = 1;
            // Each group reads a strictly increasing physical run. A
            // duplicate or out-of-order block starts another read of the
            // staged view, where earlier overwrites are already visible.
            while used < READ_PAGES
                && let Some(&(offset, slot)) = pages.peek()
                && let Ok((count, Some(block))) = page(offset)
                && first.checked_add(used as u32) == Some(block)
            {
                pages.next();
                group[used] = (count, slot);
                used += 1;
            }
            #[cfg(feature = "server-root")]
            dev.read_blocks(first, &mut prior[..used])?;
            #[cfg(not(feature = "server-root"))]
            dev.read(first, &mut prior[0])?;
            for (i, &(count, slot)) in group[..used].iter().enumerate() {
                if i != 0 {
                    load(slot, &mut next);
                }
                if prior[i][..count] != next[..count] {
                    next[count..].fill(0);
                    dev.overwrite_data(first + i as u32, &next)?;
                    changed = true;
                }
            }
        }
        if changed {
            self.set_metadata(dev, ino, meta)?;
        }
        Ok(changed)
    }
}
