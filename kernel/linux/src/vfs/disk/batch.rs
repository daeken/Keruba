//! Prepare a complete writeback before touching media. Reads see earlier
//! writes to the same block. ENOSPC or a bad inode drops the whole batch.
//! Journaled volumes use synchronous commit and checkpoint. A real I/O
//! failure keeps the disk dirty.
use super::{Block, Device, EINVAL, ENOSPC, Result, Volume};
use crate::ext4::{AllocationMap, MAX_BLOCKS};
#[cfg(keruba_dynamic_disk)]
extern crate alloc;
#[cfg(keruba_dynamic_disk)]
use self::alloc::vec::Vec;
#[cfg(keruba_dynamic_disk)]
use core::ops::Range;

// Bootstrap reserves up to 60 MiB for a writeback batch. The larger
// staging arena is also used for temporary mappings during remap.
// Other profiles retain their original 20 MiB staging bound.
pub const STAGE_BLOCKS: usize = if cfg!(feature = "bootstrap") {
    15360
} else {
    5120
};
// Keep the bootstrap table below half full, including at the stage limit.
const LOCATION_SLOTS: usize = if cfg!(feature = "bootstrap") {
    (STAGE_BLOCKS * 2).next_power_of_two()
} else {
    STAGE_BLOCKS.next_power_of_two()
};
const _: () = assert!(LOCATION_SLOTS > STAGE_BLOCKS && STAGE_BLOCKS <= u16::MAX as usize);

pub(super) struct Batch<'a> {
    device: &'a mut dyn Device,
    storage: &'a mut [Block],
    // One-based indices into keys/storage. Entries remain until publication.
    locations: [u16; LOCATION_SLOTS],
    keys: [u32; STAGE_BLOCKS],
    used: usize,
    ordered: AllocationMap,
    #[cfg(keruba_dynamic_disk)]
    zero_runs: Vec<Range<u32>>,
}

impl<'a> Batch<'a> {
    pub(super) fn new(
        device: &'a mut dyn Device,
        storage: &'a mut [Block],
        ordered: AllocationMap,
    ) -> Self {
        Self {
            device,
            storage,
            locations: [0; LOCATION_SLOTS],
            keys: [0; STAGE_BLOCKS],
            used: 0,
            ordered,
            #[cfg(keruba_dynamic_disk)]
            zero_runs: Vec::new(),
        }
    }

    fn slot(&self, block: u32) -> Result<usize> {
        if block >= MAX_BLOCKS || u64::from(block) >= self.blocks() {
            return Err(EINVAL);
        }
        // Multiply then use the high bits to distribute contiguous blocks.
        let shift = u32::BITS - LOCATION_SLOTS.ilog2();
        let start = (block.wrapping_mul(0x9e37_79b1) >> shift) as usize;
        for probe in 0..LOCATION_SLOTS {
            let slot = (start + probe) & (LOCATION_SLOTS - 1);
            let index = usize::from(self.locations[slot]);
            if index == 0 || self.keys[index - 1] == block {
                return Ok(slot);
            }
        }
        Err(ENOSPC)
    }

    fn staged(&self, block: u32) -> Result<Option<&Block>> {
        let index = self.locations[self.slot(block)?];
        Ok(index.checked_sub(1).map(|i| &self.storage[usize::from(i)]))
    }

    /// Queue a block whose contents are invisible under the old extent map.
    /// Hold its address until metadata staging has completed successfully.
    #[cfg(all(keruba_dynamic_disk, any(keruba_file_alias, test)))]
    pub(super) fn prepare_shared_zero(&mut self, block: u32) -> Result<()> {
        if block >= MAX_BLOCKS || u64::from(block) >= self.blocks() {
            return Err(EINVAL);
        }
        if let Some(last) = self.zero_runs.last_mut()
            && last.end == block
        {
            last.end = block + 1;
            return Ok(());
        }
        self.zero_runs.try_reserve(1).map_err(|_| ENOSPC)?;
        self.zero_runs.push(block..block + 1);
        Ok(())
    }

    pub(super) fn publish(
        self,
        volume: &mut Volume,
    ) -> core::result::Result<(), crate::ext4::PublishError> {
        #[cfg(keruba_dynamic_disk)]
        if !self.zero_runs.is_empty() {
            let zero = [0; crate::ext4::BLOCK_SIZE];
            for block in self.zero_runs.into_iter().flatten() {
                self.device.write(block, &zero)?;
            }
            // Once metadata is durable, these blocks become readable. Force
            // their zero contents to media before the extent edit can publish.
            self.device.flush()?;
        }
        volume.publish(
            self.device,
            &self.keys[..self.used],
            &self.storage[..self.used],
            &self.ordered,
        )
    }
}

impl Device for Batch<'_> {
    fn blocks(&self) -> u64 {
        self.device.blocks()
    }

    fn read(&mut self, block: u32, dst: &mut Block) -> Result<()> {
        if let Some(bytes) = self.staged(block)? {
            dst.copy_from_slice(bytes);
            Ok(())
        } else {
            self.device.read(block, dst)
        }
    }

    #[cfg(feature = "server-root")]
    fn read_blocks(&mut self, first: u32, dst: &mut [Block]) -> Result<()> {
        let end = u64::from(first) + dst.len() as u64;
        if end > self.blocks().min(u64::from(MAX_BLOCKS)) {
            return Err(EINVAL);
        }
        let mut done = 0;
        while done < dst.len() {
            let block = first + done as u32;
            if let Some(bytes) = self.staged(block)? {
                dst[done].copy_from_slice(bytes);
                done += 1;
                continue;
            }
            let mut end = done + 1;
            while end < dst.len() && self.staged(first + end as u32)?.is_none() {
                end += 1;
            }
            self.device.read_blocks(block, &mut dst[done..end])?;
            done = end;
        }
        Ok(())
    }

    fn write(&mut self, block: u32, src: &Block) -> Result<()> {
        let slot = self.slot(block)?;
        let location = &mut self.locations[slot];
        if *location == 0 {
            if self.used >= self.storage.len() || self.used >= STAGE_BLOCKS {
                return Err(ENOSPC);
            }
            self.keys[self.used] = block;
            self.used += 1;
            *location = self.used as u16;
        }
        self.storage[usize::from(*location - 1)].copy_from_slice(src);
        Ok(())
    }

    fn overwrite_data(&mut self, block: u32, src: &Block) -> Result<()> {
        let byte = block as usize / 8;
        if byte >= self.ordered.len() {
            return Err(EINVAL);
        }
        self.write(block, src)?;
        self.ordered[byte] |= 1 << (block % 8);
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        // This is a RAM device. Only publish() writes the underlying disk.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext4::TEST_BLOCKS;
    #[cfg(feature = "server-root")]
    use crate::ext4::{
        BLOCK_SIZE, Metadata,
        tests::{Disk, image},
    };

    struct Fake {
        blocks: u64,
        writes: Vec<(u32, u8)>,
        flushes: usize,
    }

    impl Device for Fake {
        fn blocks(&self) -> u64 {
            self.blocks
        }
        fn read(&mut self, b: u32, dst: &mut Block) -> Result<()> {
            dst.fill(b as u8);
            Ok(())
        }
        fn write(&mut self, b: u32, src: &Block) -> Result<()> {
            self.writes.push((b, src[0]));
            Ok(())
        }
        fn flush(&mut self) -> Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    #[test]
    fn failed_staging_does_not_publish_and_overwrites_are_coalesced() {
        let mut fake = Fake {
            blocks: 4,
            writes: Vec::new(),
            flushes: 0,
        };
        let mut tmp = [[0; 4096]; 2];
        {
            let mut batch = Batch::new(
                &mut fake,
                &mut tmp,
                crate::ext4::new_bitmap(TEST_BLOCKS as usize / 8, 0).unwrap(),
            );
            batch.write(1, &[4; 4096]).unwrap();
            batch.write(3, &[5; 4096]).unwrap();
            assert_eq!(batch.write(4, &[0; 4096]), Err(EINVAL));
            assert_eq!(batch.write(2, &[0; 4096]), Err(ENOSPC));
        }
        assert!(fake.writes.is_empty());
        let mut batch = Batch::new(
            &mut fake,
            &mut tmp,
            crate::ext4::new_bitmap(TEST_BLOCKS as usize / 8, 0).unwrap(),
        );
        let mut data = [0; 4096];
        batch.read(1, &mut data).unwrap();
        assert_eq!(&data, &[1; 4096]);
        batch.write(1, &[7; 4096]).unwrap();
        batch.write(3, &[9; 4096]).unwrap();
        batch.write(1, &[8; 4096]).unwrap();
        batch.read(1, &mut data).unwrap();
        assert_eq!(&data, &[8; 4096]);
        let (mut volume, _) = Volume::open(&mut crate::ext4::tests::image(256))
            .unwrap()
            .stage()
            .unwrap();
        batch.publish(&mut volume).unwrap();
        assert_eq!(fake.writes, &[(1, 8), (3, 9)]);
        assert_eq!(fake.flushes, 1);
    }

    #[test]
    fn staging_retains_high_home_keys_and_their_ordered_bits() {
        let mut fake = Fake {
            blocks: u64::from(MAX_BLOCKS) + 1,
            writes: Vec::new(),
            flushes: 0,
        };
        let mut tmp = [[0; 4096]; 4];
        let mut batch = Batch::new(
            &mut fake,
            &mut tmp,
            crate::ext4::new_bitmap(TEST_BLOCKS as usize / 8, 0).unwrap(),
        );
        // 8,222 and 65,536 collide at the initial hash bucket.
        let homes = [65_535, 8_222, 65_536, TEST_BLOCKS - 1];
        for (home, byte) in homes.into_iter().zip([1, 2, 3, 4]) {
            batch.write(home, &[byte; 4096]).unwrap();
        }
        batch.overwrite_data(homes[2], &[5; 4096]).unwrap();
        batch.overwrite_data(homes[3], &[6; 4096]).unwrap();
        assert_eq!(&batch.keys[..batch.used], &homes);
        assert_eq!(batch.ordered[usize::from(u16::MAX) / 8], 0);
        assert_eq!(batch.ordered[65_536 / 8], 1);
        assert_eq!(batch.ordered[TEST_BLOCKS as usize / 8 - 1], 1 << 7);
        let mut actual = [0; 4096];
        for (home, byte) in homes.into_iter().zip([1, 2, 5, 6]) {
            batch.read(home, &mut actual).unwrap();
            assert_eq!(actual, [byte; 4096]);
        }
        assert_eq!(batch.read(MAX_BLOCKS, &mut actual), Err(EINVAL));
        assert_eq!(batch.overwrite_data(MAX_BLOCKS, &actual), Err(EINVAL));
    }

    #[cfg(feature = "server-root")]
    struct Tracked {
        disk: Disk,
        reads: Vec<(u32, usize)>,
        failed_read: Option<u32>,
    }

    #[cfg(feature = "server-root")]
    impl Device for Tracked {
        fn blocks(&self) -> u64 {
            self.disk.blocks()
        }

        fn read(&mut self, block: u32, dst: &mut Block) -> Result<()> {
            self.read_blocks(block, core::slice::from_mut(dst))
        }

        fn read_blocks(&mut self, start: u32, dst: &mut [Block]) -> Result<()> {
            self.reads.push((start, dst.len()));
            let range = start..start + dst.len() as u32;
            if self.failed_read.is_some_and(|bad| range.contains(&bad)) {
                return Err(5);
            }
            for (block, out) in range.zip(dst) {
                out.copy_from_slice(self.disk.block(block));
            }
            Ok(())
        }

        fn write(&mut self, block: u32, src: &Block) -> Result<()> {
            self.disk.write(block, src)
        }

        fn flush(&mut self) -> Result<()> {
            self.disk.flush()
        }
    }

    #[test]
    #[cfg(feature = "server-root")]
    fn batched_reads_split_at_staged_blocks_and_propagate_media_errors() {
        let mut dev = Tracked {
            disk: Disk::new(vec![0; 8 * BLOCK_SIZE]),
            reads: Vec::new(),
            failed_read: Some(3),
        };
        let mut staging = [[0; BLOCK_SIZE]; 1];
        let mut out = [[0xff; BLOCK_SIZE]; 5];
        {
            let mut batch = Batch::new(
                &mut dev,
                &mut staging,
                crate::ext4::new_bitmap(TEST_BLOCKS as usize / 8, 0).unwrap(),
            );
            batch.write(3, &[3; BLOCK_SIZE]).unwrap();
            batch.read_blocks(1, &mut out).unwrap();
            for (i, bytes) in out.iter().enumerate() {
                assert_eq!(*bytes, [if i == 2 { 3 } else { 0 }; BLOCK_SIZE]);
            }
        }
        assert_eq!(dev.reads, [(1, 2), (4, 2)]);

        dev.failed_read = Some(4);
        dev.reads.clear();
        let mut batch = Batch::new(
            &mut dev,
            &mut staging,
            crate::ext4::new_bitmap(TEST_BLOCKS as usize / 8, 0).unwrap(),
        );
        batch.write(3, &[5; BLOCK_SIZE]).unwrap();
        assert_eq!(batch.read_blocks(1, &mut out), Err(5));
        assert_eq!(dev.reads, [(1, 2), (4, 2)]);
        assert!(dev.disk.writes.is_empty());
        assert_eq!(dev.disk.flushes, 0);
    }

    #[test]
    #[cfg(feature = "server-root")]
    fn shared_writeback_batches_prior_reads_and_compares_duplicates_to_staged_bytes() {
        const PAGES: usize = 40;
        let mut dev = Tracked {
            disk: image(256),
            reads: Vec::new(),
            failed_read: None,
        };
        let mut volume = Volume::open(&mut dev).unwrap();
        volume.begin(&mut dev).unwrap();
        let mut data = vec![0x41; (PAGES - 1) * BLOCK_SIZE + 7];
        let mut meta = Metadata {
            mode: 0o100600,
            size: data.len() as u64,
            links: 1,
            ..Metadata::default()
        };
        let ino = volume.create(&mut dev, meta, &data).unwrap();
        dev.reads.clear();
        let data_len = data.len();
        assert_eq!(volume.read(&mut dev, ino, 0, &mut data), Ok(data_len));
        let (first, full) = dev.reads[1];
        assert_eq!(full, PAGES - 1);

        meta.mtime.sec = 10;
        dev.reads.clear();
        dev.disk.writes.clear();
        let flushes = dev.disk.flushes;
        let mut staging = [[0; BLOCK_SIZE]; 8];
        let (mut staged, ordered) = volume.stage().unwrap();
        let pages = (0..PAGES)
            .map(|i| (i * BLOCK_SIZE, i))
            .chain([(0, PAGES), (5 * BLOCK_SIZE, PAGES + 1)]);
        let mut loaded = Vec::new();
        let mut batch = Batch::new(&mut dev, &mut staging, ordered);
        assert_eq!(
            staged.write_shared_pages(&mut batch, ino, meta, pages, |slot, out| {
                loaded.push(slot);
                out.fill(match slot {
                    0 => 0x52,
                    17 => 0x53,
                    39 => 0x54,
                    41 => 0x56,
                    _ => 0x41,
                });
            }),
            Ok(true)
        );
        assert!(loaded.into_iter().eq(0..PAGES + 2));
        assert_eq!(
            &batch.keys[..4],
            &[first, first + 17, first + 39, first + 5]
        );
        let mut out = [0; BLOCK_SIZE];
        batch.read(first, &mut out).unwrap();
        assert_eq!(out, [0x41; BLOCK_SIZE]);
        batch.read(first + 39, &mut out).unwrap();
        assert_eq!(&out[..7], &[0x54; 7]);
        assert!(out[7..].iter().all(|&byte| byte == 0));
        batch.read(first + 5, &mut out).unwrap();
        assert_eq!(out, [0x56; BLOCK_SIZE]);
        let reads: Vec<_> = dev
            .reads
            .iter()
            .copied()
            .filter(|&(block, _)| (first..first + PAGES as u32).contains(&block))
            .collect();
        // The previous per-page path issued 41 media reads for these inputs.
        assert_eq!(
            reads,
            [
                (first, 16),
                (first + 16, 16),
                (first + 32, 8),
                (first + 5, 1)
            ]
        );
        assert!(dev.disk.writes.is_empty());
        assert_eq!(dev.disk.flushes, flushes);
    }
}
