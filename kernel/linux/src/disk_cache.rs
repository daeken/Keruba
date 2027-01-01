//! Small physical-block read cache for the single-owner Arm Ubuntu disk.
//! Only completed transfers populate it. Every write reaches the device,
//! including journal writes, checkpoint copies and ordered data.
use super::{Block, Device, Media, Result};

const SETS: usize = 128;
const WAYS: usize = 4;

#[derive(Clone, Copy)]
pub(crate) struct Set {
    keys: [Option<u32>; WAYS],
    data: [Block; WAYS],
    next: usize,
}

impl Set {
    const EMPTY: Self = Self {
        keys: [None; WAYS],
        data: [[0; super::BLOCK_SIZE]; WAYS],
        next: 0,
    };

    fn find(&self, block: u32) -> Option<usize> {
        self.keys.iter().position(|&key| key == Some(block))
    }

    fn remember(&mut self, block: u32, bytes: &Block) {
        let slot = self
            .keys
            .iter()
            .position(Option::is_none)
            .unwrap_or(self.next);
        self.keys[slot] = Some(block);
        self.data[slot].copy_from_slice(bytes);
        self.next = (slot + 1) % WAYS;
    }
}

pub(crate) type Store = [Set; SETS];
#[cfg(not(test))]
pub(crate) const fn empty() -> Store {
    [Set::EMPTY; SETS]
}

fn invalidate(store: &mut Store) {
    for set in store {
        set.keys.fill(None);
    }
}

pub(crate) struct Cached<'a> {
    media: &'a mut dyn Media,
    store: &'a mut Store,
}

impl<'a> Cached<'a> {
    pub(crate) fn new(media: &'a mut dyn Media, store: &'a mut Store) -> Self {
        invalidate(store);
        Self { media, store }
    }

    fn forward(&mut self, block: u32, src: &Block, overwrite: bool) -> Result<()> {
        // Remove the old entry even if the operation fails after the
        // device has begun modifying the sector range.
        let set = &mut self.store[block as usize % SETS];
        let hit = set.find(block);
        if let Some(i) = hit {
            set.keys[i] = None;
        }
        if overwrite {
            self.media.overwrite_data(block, src)?;
        } else {
            self.media.write(block, src)?;
        }
        // Sequential writes should not evict unrelated read-mostly blocks.
        if let Some(i) = hit {
            set.data[i].copy_from_slice(src);
            set.keys[i] = Some(block);
        }
        Ok(())
    }
}

impl Device for Cached<'_> {
    fn blocks(&self) -> u64 {
        self.media.blocks()
    }

    fn read(&mut self, block: u32, dst: &mut Block) -> Result<()> {
        let set = &mut self.store[block as usize % SETS];
        if let Some(slot) = set.find(block) {
            self.media.ready()?;
            dst.copy_from_slice(&set.data[slot]);
        } else {
            self.media.read(block, dst)?;
            set.remember(block, dst);
        }
        Ok(())
    }

    #[cfg(feature = "server-root")]
    fn read_blocks(&mut self, first: u32, dst: &mut [Block]) -> Result<()> {
        let end = u64::from(first) + dst.len() as u64;
        if end > self.blocks().min(u64::from(u32::MAX) + 1) {
            return Err(22);
        }
        let mut done = 0;
        while done < dst.len() {
            let block = first + done as u32;
            let set = &self.store[block as usize % SETS];
            if let Some(slot) = set.find(block) {
                self.media.ready()?;
                dst[done].copy_from_slice(&set.data[slot]);
                done += 1;
                continue;
            }

            // Forward just the cold portion and publish it after successful
            // completion. Existing hot blocks retain their read semantics.
            let next_hit = (done + 1..dst.len()).find(|&offset| {
                let block = first + offset as u32;
                self.store[block as usize % SETS].find(block).is_some()
            });
            let end = next_hit.unwrap_or(dst.len());
            let dst = &mut dst[done..end];
            self.media.read_blocks(block, dst)?;
            for (offset, bytes) in dst.iter().enumerate() {
                let block = block + offset as u32;
                self.store[block as usize % SETS].remember(block, bytes);
            }
            done = end;
        }
        Ok(())
    }

    fn write(&mut self, block: u32, src: &Block) -> Result<()> {
        self.forward(block, src, false)
    }
    #[cfg(feature = "server-root")]
    fn write_blocks(&mut self, first: u32, src: &[Block]) -> Result<()> {
        let end = u64::from(first) + src.len() as u64;
        if end > self.blocks().min(u64::from(u32::MAX) + 1) {
            return Err(22);
        }
        // Only this owner can read the cache during a synchronous request.
        // On error the device may have written any prefix of the run.
        self.media
            .write_blocks(first, src)
            .inspect_err(|_| invalidate(self.store))?;
        for (offset, data) in src.iter().enumerate() {
            let block = first + offset as u32;
            let set = &mut self.store[block as usize % SETS];
            if let Some(slot) = set.find(block) {
                set.data[slot].copy_from_slice(data);
            }
        }
        Ok(())
    }
    fn overwrite_data(&mut self, block: u32, src: &Block) -> Result<()> {
        self.forward(block, src, true)
    }
    fn flush(&mut self) -> Result<()> {
        self.media.flush().inspect_err(|_| invalidate(self.store))
    }
}

impl Media for Cached<'_> {
    fn ready(&mut self) -> Result<()> {
        self.media.ready()
    }

    fn readonly(&self) -> bool {
        self.media.readonly()
    }

    fn timeout(&self) -> Option<crate::virtio::BlockTimeout> {
        self.media.timeout()
    }

    fn stop(&mut self) -> Result<()> {
        invalidate(self.store);
        self.media.stop()
    }
}

#[cfg(test)]
#[path = "disk_cache_tests.rs"]
mod tests;
