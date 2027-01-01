//! Replay locations for dynamic disks, allocated in chunks indexed by home block.

use super::locations;
use crate::ext4::{ENOSPC, Vec, heap_filled};

const CHUNK: usize = 1024;
// Keep the directory sparse too. A maximum-sized volume needs only 4,096
// root entries, and an empty journal allocates no leaf tables.
const DIRECTORY: usize = 1024;

#[derive(Default)]
struct Page {
    slots: Vec<u16>,
    queued: bool,
}

pub(super) struct Locations {
    blocks: usize,
    directories: Vec<Vec<Page>>,
    touched: Vec<usize>,
}

impl Locations {
    pub(super) fn new(blocks: usize) -> Result<Self, i32> {
        let count = blocks.div_ceil(CHUNK * DIRECTORY);
        let mut directories = Vec::new();
        directories.try_reserve_exact(count).map_err(|_| ENOSPC)?;
        directories.resize_with(count, Vec::new);
        Ok(Self {
            blocks,
            directories,
            touched: Vec::new(),
        })
    }

    pub(super) fn len(&self) -> usize {
        self.blocks
    }

    pub(super) fn get(&self, home: usize) -> u16 {
        let index = home / CHUNK;
        self.directories[index / DIRECTORY]
            .get(index % DIRECTORY)
            .and_then(|page| page.slots.get(home % CHUNK))
            .copied()
            .unwrap_or(0)
    }

    fn page(&mut self, index: usize) -> Result<&mut Page, i32> {
        let dir_index = index / DIRECTORY;
        let directory = &mut self.directories[dir_index];
        if directory.is_empty() {
            let count = (self.blocks.div_ceil(CHUNK) - dir_index * DIRECTORY).min(DIRECTORY);
            directory.try_reserve_exact(count).map_err(|_| ENOSPC)?;
            directory.resize_with(count, Page::default);
        }
        let page = &mut directory[index % DIRECTORY];
        if page.slots.is_empty() {
            let count = (self.blocks - index * CHUNK).min(CHUNK);
            page.slots = heap_filled(count, 0)?;
        }
        Ok(page)
    }

    pub(super) fn pending(&mut self, home: usize) -> Result<&mut u16, i32> {
        let index = home / CHUNK;
        let queued = self.page(index)?.queued;
        let page = &mut self.directories[index / DIRECTORY][index % DIRECTORY];
        if !queued {
            // All changes remain in the recovery view until validation.
            self.touched.try_reserve(1).map_err(|_| ENOSPC)?;
            self.touched.push(index);
            page.queued = true;
        }
        Ok(&mut page.slots[home % CHUNK])
    }

    pub(super) fn commit(&mut self, pending: &mut Self) -> Result<(), i32> {
        for index in pending.touched.drain(..) {
            let page = &mut pending.directories[index / DIRECTORY][index % DIRECTORY];
            for (offset, update) in page.slots.iter_mut().enumerate() {
                if *update == 0 {
                    continue;
                }
                let original = self.get(index * CHUNK + offset);
                let mut merged = original;
                locations::commit(&mut merged, update);
                if merged != original {
                    self.page(index)?.slots[offset] = merged;
                }
            }
            page.queued = false;
        }
        Ok(())
    }

    pub(super) fn next_home(&self, start: u32) -> Option<u32> {
        let start = start as usize;
        let span = CHUNK * DIRECTORY;
        for (index, directory) in self.directories.iter().enumerate().skip(start / span) {
            let base = index * span;
            let first = start.saturating_sub(base) / CHUNK;
            for (index, page) in directory.iter().enumerate().skip(first) {
                let base = base + index * CHUNK;
                let offset = start.saturating_sub(base);
                if let Some(found) = page
                    .slots
                    .get(offset..)
                    .and_then(|slots| slots.iter().position(|&slot| slot != 0))
                {
                    return Some((base + offset + found) as u32);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commits_only_touched_chunks_and_preserves_full_home_indices() {
        let home = u32::MAX as usize - 1;
        let mut committed = Locations::new(home + 1).unwrap();
        let mut pending = Locations::new(home + 1).unwrap();
        locations::stage(pending.pending(home).unwrap(), 2, true);
        locations::stage(pending.pending(home).unwrap(), 3, true);
        locations::revoke(pending.pending(0).unwrap());
        assert_eq!(pending.touched.len(), 2);
        committed.commit(&mut pending).unwrap();
        assert!(pending.touched.is_empty());
        assert!(committed.directories[0].is_empty());
        assert_eq!(
            committed
                .directories
                .iter()
                .filter(|dir| !dir.is_empty())
                .count(),
            1
        );
        assert_eq!(committed.next_home(0), Some(home as u32));
        assert_eq!(committed.get(home), locations::ESCAPED | 3);
        assert_eq!(committed.get(home - 1), 0);
        assert_eq!(committed.next_home(home as u32 + 1), None);
        locations::revoke(pending.pending(home).unwrap());
        committed.commit(&mut pending).unwrap();
        assert_eq!(committed.next_home(0), None);
    }
}
