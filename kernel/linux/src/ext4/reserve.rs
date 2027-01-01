//! Staged preallocation, hole punching and zero ranges for regular files.
use core::ops::Range;

use super::{
    BLOCK_SIZE, Device, EFBIG, EINVAL, EIO, EOPNOTSUPP, EROFS, MAX_FILE_BYTES, Map, Metadata,
    S_IFMT, S_IFREG, State, Volume, block_count,
};

const BLOCK_BYTES: u64 = BLOCK_SIZE as u64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Operation {
    Allocate,
    Punch,
    Zero,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Reserve {
    operation: Operation,
    keep_size: bool,
    start: u64,
    end: u64,
}

impl Reserve {
    pub(crate) fn new(mode: u32, offset: i64, len: i64) -> Result<Self, i32> {
        if offset < 0 || len <= 0 {
            return Err(EINVAL);
        }
        let operation = match mode {
            0 | 1 => Operation::Allocate,
            3 => Operation::Punch,
            16 | 17 => Operation::Zero,
            _ => return Err(EOPNOTSUPP),
        };
        let end = offset.checked_add(len).ok_or(EFBIG)? as u64;
        if end > MAX_FILE_BYTES {
            return Err(EFBIG);
        }
        Ok(Self {
            operation,
            keep_size: mode & 1 != 0,
            start: offset as u64,
            end,
        })
    }

    pub(crate) fn size(self, old: u64) -> u64 {
        if self.keep_size {
            old
        } else {
            old.max(self.end)
        }
    }

    fn bytes(self, size: u64) -> Range<u64> {
        if self.operation == Operation::Punch {
            // Match ext4: a punch starting at or past EOF leaves reservations
            // there intact. A punch crossing EOF can release the final page.
            if self.start >= size {
                return 0..0;
            }
            if self.end > size {
                return self.start..block_count(size) * BLOCK_BYTES;
            }
        }
        self.start..self.end
    }
}

impl Volume {
    /// Apply an admitted fallocate request. The caller discards the staged
    /// volume and device if allocation or I/O fails.
    pub(crate) fn reserve_range(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        meta: Metadata,
        request: Reserve,
    ) -> Result<(), i32> {
        self.writable()?;
        if !self.staged {
            return Err(EROFS);
        }
        if meta.size > MAX_FILE_BYTES {
            return Err(EFBIG);
        }
        let mut inode = self.inode(dev, ino)?;
        let old = inode.metadata()?;
        if old.mode & S_IFMT != S_IFREG
            || meta.mode & S_IFMT != S_IFREG
            || meta.links == 0
            || meta.size != request.size(old.size)
        {
            return Err(EINVAL);
        }
        let old_map = self.map(dev, ino, &inode, old)?;
        inode.set_metadata(meta)?;

        let bytes = request.bytes(old.size);
        let touched = (bytes.start / BLOCK_BYTES) as u32..block_count(bytes.end) as u32;
        let whole = block_count(bytes.start) as u32..(bytes.end / BLOCK_BYTES) as u32;
        let desired = |logical, before: Option<bool>| {
            if !touched.contains(&logical) {
                return before;
            }
            match request.operation {
                Operation::Punch if whole.contains(&logical) => None,
                Operation::Punch => before,
                Operation::Zero if whole.contains(&logical) => Some(true),
                Operation::Allocate | Operation::Zero => before.or(Some(true)),
            }
        };
        let punch = request.operation == Operation::Punch;
        let remap = if punch {
            old_map.has_mapping_in(&whole)
        } else {
            touched.clone().any(|logical| {
                let before = old_map.physical(logical).map(|(_, unwritten)| unwritten);
                desired(logical, before) != before
            })
        };
        let mut bitmap = self.copy_block_bitmap()?;
        let mut updated_map = Map::new();
        let map = if remap {
            let end = old_map.end_block().max(u64::from(touched.end));
            let new = if punch { 0..0 } else { touched.clone() };
            self.assign_pages(
                &mut bitmap,
                ino,
                &old_map,
                end,
                new,
                desired,
                &mut updated_map,
            )?;
            inode.set_extent_payload(&updated_map);
            &updated_map
        } else {
            &old_map
        };

        // Whole pages are represented by holes or unwritten extents. Only
        // initialized endpoint pages and the old EOF tail can need data I/O.
        let zero = request.operation != Operation::Allocate;
        let growing = meta.size > old.size;
        let candidates = [
            (zero && !bytes.start.is_multiple_of(BLOCK_BYTES)).then_some(bytes.start),
            (zero && !bytes.end.is_multiple_of(BLOCK_BYTES)).then_some(bytes.end),
            (growing && !old.size.is_multiple_of(BLOCK_BYTES)).then_some(old.size),
        ]
        .map(|offset| offset.map(|at| (at / BLOCK_BYTES) as u32));
        self.state = State::Failed;
        let mut prior = [0; BLOCK_SIZE];
        for (i, logical) in candidates.into_iter().enumerate() {
            let Some(logical) = logical else { continue };
            if candidates[..i].contains(&Some(logical)) {
                continue;
            }
            let Some((physical, false)) = map.physical(logical) else {
                continue;
            };
            if old_map.physical(logical) != Some((physical, false)) {
                return Err(EIO);
            }
            dev.read(physical, &mut prior)?;
            let mut next = prior;
            let page = u64::from(logical) * BLOCK_BYTES;
            let within = |at: u64| at.saturating_sub(page).min(BLOCK_BYTES) as usize;
            if zero {
                next[within(bytes.start)..within(bytes.end)].fill(0);
            }
            if growing {
                next[within(old.size)..].fill(0);
            }
            if prior != next {
                dev.overwrite_data(physical, &next)?;
            }
        }
        self.finish_install(dev, ino, &inode, remap.then_some(map), bitmap)
    }
}

#[cfg(test)]
mod tests;
