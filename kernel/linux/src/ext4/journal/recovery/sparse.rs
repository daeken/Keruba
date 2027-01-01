//! Replay locations for dynamic disks, allocated in chunks indexed by home block.

use super::locations;
use crate::ext4::{ENOSPC, Vec, heap_filled};

const CHUNK: usize = 1024;

#[derive(Default)]
struct Page {
    slots: Vec<u16>,
    queued: bool,
}

pub(super) struct Locations {
    blocks: usize,
    pages: Vec<Page>,
    touched: Vec<usize>,
}

impl Locations {
    pub(super) fn new(blocks: usize) -> Result<Self, i32> {
        let count = blocks.div_ceil(CHUNK);
        let mut pages = Vec::new();
        pages.try_reserve_exact(count).map_err(|_| ENOSPC)?;
        pages.resize_with(count, Page::default);
        // A pending page can be queued at most once per transaction.
        let mut touched = Vec::new();
        touched.try_reserve_exact(count).map_err(|_| ENOSPC)?;
        Ok(Self {
            blocks,
            pages,
            touched,
        })
    }

    pub(super) fn len(&self) -> usize {
        self.blocks
    }

    pub(super) fn get(&self, home: usize) -> u16 {
        self.pages[home / CHUNK]
            .slots
            .get(home % CHUNK)
            .copied()
            .unwrap_or(0)
    }

    fn page(&mut self, index: usize) -> Result<&mut Page, i32> {
        let page = &mut self.pages[index];
        if page.slots.is_empty() {
            let count = (self.blocks - index * CHUNK).min(CHUNK);
            page.slots = heap_filled(count, 0)?;
        }
        Ok(page)
    }

    pub(super) fn pending(&mut self, home: usize) -> Result<&mut u16, i32> {
        let index = home / CHUNK;
        self.page(index)?;
        let page = &mut self.pages[index];
        if !page.queued {
            self.touched.push(index);
            page.queued = true;
        }
        Ok(&mut page.slots[home % CHUNK])
    }

    pub(super) fn commit(&mut self, pending: &mut Self) -> Result<(), i32> {
        for index in pending.touched.drain(..) {
            let page = &mut pending.pages[index];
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
        self.pages
            .iter()
            .enumerate()
            .skip(start / CHUNK)
            .find_map(|(index, page)| {
                let base = index * CHUNK;
                let offset = start.saturating_sub(base);
                let found = page
                    .slots
                    .get(offset..)?
                    .iter()
                    .position(|&slot| slot != 0)?;
                Some((base + offset + found) as u32)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commits_only_touched_chunks_and_preserves_full_home_indices() {
        let home = 16_777_216 - 2;
        let mut committed = Locations::new(home + 1).unwrap();
        let mut pending = Locations::new(home + 1).unwrap();
        locations::stage(pending.pending(home).unwrap(), 2, true);
        locations::stage(pending.pending(home).unwrap(), 3, true);
        locations::revoke(pending.pending(0).unwrap());
        assert_eq!(pending.touched.len(), 2);
        committed.commit(&mut pending).unwrap();
        assert!(pending.touched.is_empty());
        assert!(committed.pages[0].slots.is_empty());
        assert_eq!(committed.next_home(0), Some(home as u32));
        assert_eq!(committed.get(home), locations::ESCAPED | 3);
        assert_eq!(committed.get(home - 1), 0);
        assert_eq!(committed.next_home(home as u32 + 1), None);
        locations::revoke(pending.pending(home).unwrap());
        committed.commit(&mut pending).unwrap();
        assert_eq!(committed.next_home(0), None);
    }
}
