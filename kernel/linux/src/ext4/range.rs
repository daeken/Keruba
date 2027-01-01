//! Staged byte-range edits to regular files without a full-file RAM buffer.
use core::ops::Range;

use super::{
    AllocationMap, BLOCK_SIZE, Block, Device, EFBIG, EINVAL, EIO, ENOSPC, EROFS,
    MAX_FILE_BYTES as MAX_SIZE, Map, Metadata, S_IFMT, S_IFREG, State, Volume, block_count,
};

#[cfg(any(keruba_file_alias, all(test, keruba_dynamic_disk)))]
mod shared;
mod window;

const BLOCK_BYTES: u64 = BLOCK_SIZE as u64;
// Bound zeroing to 32 KiB on each side of the caller's write.
const MAX_ZEROOUT_PAGES: u64 = 8;

fn expand_unwritten(map: &Map, touched: &Range<u32>, eof: u64) -> Range<u32> {
    if touched.is_empty() {
        return touched.clone();
    }
    let mut expanded = touched.clone();
    if let Some(left) = map.unwritten_extent(touched.start)
        && u64::from(touched.start) - left.start <= MAX_ZEROOUT_PAGES
    {
        expanded.start = left.start as u32;
    }
    if let Some(right) = map.unwritten_extent(touched.end - 1)
        && right.end <= eof
        && right.end - u64::from(touched.end) <= MAX_ZEROOUT_PAGES
    {
        expanded.end = right.end as u32;
    }
    expanded
}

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
        let bytes = window::edit_bytes(offset, data.len(), MAX_SIZE).ok_or(EFBIG)?;
        let mut inode = self.inode(dev, ino)?;
        let old = inode.metadata()?;
        if old.mode & S_IFMT != S_IFREG
            || (!data.is_empty() && meta.size != old.size.max(bytes.end))
        {
            return Err(EINVAL);
        }
        let old_map = self.map(dev, ino, &inode, old)?;
        inode.set_metadata(meta)?;

        let mut touched = (bytes.start / BLOCK_BYTES) as u32..block_count(bytes.end) as u32;
        // Preallocation past EOF survives ordinary writes and growth.
        // Explicit shrinking truncation drops the mappings past the new end.
        let shrink = data.is_empty() && meta.size <= old.size;
        let keep = if shrink {
            block_count(meta.size)
        } else {
            block_count(meta.size).max(old_map.end_block())
        };
        let remap = old_map.end_block() > keep
            || touched
                .clone()
                .any(|logical| !matches!(old_map.physical(logical), Some((_, false))));
        let mut bitmap = self.copy_block_bitmap()?;
        let mut new_map = Map::new();
        let map = if remap {
            let plan = |bitmap: &mut AllocationMap, map: &mut Map, pages: &Range<u32>| {
                self.assign_pages(
                    bitmap,
                    ino,
                    &old_map,
                    keep,
                    pages.clone(),
                    |logical, prior| {
                        if pages.contains(&logical) {
                            Some(false)
                        } else {
                            prior
                        }
                    },
                    map,
                )
            };
            if let Err(error) = plan(&mut bitmap, &mut new_map, &touched) {
                if error != ENOSPC {
                    return Err(error);
                }
                // An in-place conversion can need an extra extent leaf.
                // Avoid the split by zeroing nearby reserved pages when the
                // exact map cannot fit. Retry before staging any data writes.
                let expanded = expand_unwritten(&old_map, &touched, block_count(meta.size));
                if expanded == touched {
                    return Err(ENOSPC);
                }
                bitmap = self.copy_block_bitmap()?;
                new_map = Map::new();
                plan(&mut bitmap, &mut new_map, &expanded)?;
                touched = expanded;
            }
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
            let old_address = old_map.physical(logical);
            let initialized = old_address == Some((physical, false));
            if initialized {
                dev.read(physical, &mut prior)?;
            }
            let preserve = window::preserved_prefix(logical, prefix, initialized);
            next[..preserve].copy_from_slice(&prior[..preserve]);
            next[preserve..].fill(0);
            if let Some(copy) = window::overlap(logical, &bytes) {
                next[copy.destination].copy_from_slice(&data[copy.source]);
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
