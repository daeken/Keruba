//! Staged byte-range edits to regular files without a full-file RAM buffer.
use super::{
    BLOCK_SIZE, Block, Device, EFBIG, EINVAL, EIO, EROFS, MAX_FILE_BYTES as MAX_SIZE, Map,
    Metadata, S_IFMT, S_IFREG, State, Volume, block_count,
};

const BLOCK_BYTES: u64 = BLOCK_SIZE as u64;

impl Volume {
    /// Edit an existing regular inode. Empty `data` truncates to `meta.size`.
    /// Rebuilding the extent map keeps initialized data and touched reservations.
    /// The caller discards the staged volume and device on failure.
    pub(crate) fn edit_range(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        meta: Metadata,
        offset: u64,
        data: &[u8],
    ) -> Result<(), i32> {
        self.writable()?;
        if !self.staged {
            return Err(EROFS);
        }
        if meta.size > MAX_SIZE {
            return Err(EFBIG);
        }
        if meta.mode & S_IFMT != S_IFREG || meta.links == 0 {
            return Err(EINVAL);
        }
        let bytes = if data.is_empty() {
            0..0
        } else {
            let end = offset
                .checked_add(data.len() as u64)
                .filter(|&end| end <= MAX_SIZE)
                .ok_or(EFBIG)?;
            offset..end
        };
        let mut inode = self.inode(dev, ino)?;
        let old = inode.metadata()?;
        if old.mode & S_IFMT != S_IFREG
            || (!data.is_empty() && meta.size != old.size.max(bytes.end))
        {
            return Err(EINVAL);
        }
        let old_map = self.map(dev, ino, &inode, old)?;
        inode.set_metadata(meta)?;

        let touched = (bytes.start / BLOCK_BYTES) as u32..block_count(bytes.end) as u32;
        let keep = block_count(meta.size);
        let mut remap = touched
            .clone()
            .any(|logical| !matches!(old_map.physical(logical), Some((_, false))));
        if meta.size < old.size && !remap {
            old_map.visit_data(|logical, _| {
                remap |= u64::from(logical) >= keep;
                Ok(())
            })?;
        }
        let mut bitmap = self.block_bitmap;
        let mut new_map = Map::new();
        let map = if remap {
            self.assign(
                &mut bitmap,
                ino,
                &old_map,
                keep,
                |logical, initialized| {
                    u64::from(logical) < keep && (initialized || touched.contains(&logical))
                },
                &mut new_map,
            )?;
            inode.set_extent_payload(&new_map);
            &new_map
        } else {
            &old_map
        };

        // On shrink clear the new EOF tail. On extension clear the old EOF
        // tail before it can become visible, even when the write is farther on.
        // Only a previously initialized partial block can need this extra I/O.
        let prefix = old.size.min(meta.size);
        let tail = (old.size != meta.size && !prefix.is_multiple_of(BLOCK_BYTES))
            .then_some((prefix / BLOCK_BYTES) as u32)
            .filter(|page| {
                !touched.contains(page) && matches!(map.physical(*page), Some((_, false)))
            });
        self.state = State::Failed;
        let mut prior: Block = [0; BLOCK_SIZE];
        let mut next: Block = [0; BLOCK_SIZE];
        for logical in touched.chain(tail) {
            let Some((physical, false)) = map.physical(logical) else {
                return Err(EIO);
            };
            let page = u64::from(logical) * BLOCK_BYTES;
            let old_address = old_map.physical(logical);
            let initialized = old_address == Some((physical, false));
            let preserve = if initialized {
                dev.read(physical, &mut prior)?;
                prefix.saturating_sub(page).min(BLOCK_BYTES) as usize
            } else {
                0
            };
            next[..preserve].copy_from_slice(&prior[..preserve]);
            next[preserve..].fill(0);
            let start = bytes.start.max(page);
            let end = bytes.end.min(page + BLOCK_BYTES);
            if start < end {
                let within = (start - page) as usize;
                let from = (start - bytes.start) as usize;
                let len = (end - start) as usize;
                next[within..within + len].copy_from_slice(&data[from..from + len]);
            }
            if !initialized || next != prior {
                if old_address.is_some_and(|(block, _)| block == physical) {
                    dev.overwrite_data(physical, &next)?;
                } else {
                    dev.write(physical, &next)?;
                }
            }
        }
        self.finish_install(dev, ino, &inode, remap.then_some(map), bitmap)
    }
}

#[cfg(test)]
mod tests;
