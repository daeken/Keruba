//! Prepare a complete writeback before touching media. Reads see earlier
//! writes to the same block. ENOSPC or a bad inode drops the whole batch.
//! Journaled volumes use synchronous commit and checkpoint. A real I/O
//! failure keeps the disk dirty.
use super::{Block, Device, EINVAL, ENOSPC, Result, Volume};
use crate::ext4::{AllocationMap, MAX_BLOCKS};

// At most 16 MiB of file contents, plus partial blocks, directories,
// extent nodes and filesystem metadata. The driver never DMA-maps this.
pub const STAGE_BLOCKS: usize = 5120;
const LOCATION_SLOTS: usize = STAGE_BLOCKS.next_power_of_two();
const _: () = assert!(LOCATION_SLOTS > STAGE_BLOCKS && STAGE_BLOCKS <= u16::MAX as usize);

pub(super) struct Batch<'a> {
    device: &'a mut dyn Device,
    storage: &'a mut [Block],
    // One-based indices into keys/storage. Entries remain until publication.
    locations: [u16; LOCATION_SLOTS],
    keys: [u32; STAGE_BLOCKS],
    used: usize,
    ordered: AllocationMap,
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

    pub(super) fn publish(
        self,
        volume: &mut Volume,
    ) -> core::result::Result<(), crate::ext4::PublishError> {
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
        let index = self.locations[self.slot(block)?];
        if index != 0 {
            dst.copy_from_slice(&self.storage[usize::from(index - 1)]);
            Ok(())
        } else {
            self.device.read(block, dst)
        }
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
        self.write(block, src)?;
        self.ordered[block as usize / 8] |= 1 << (block % 8);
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
            let mut batch = Batch::new(&mut fake, &mut tmp, [0; MAX_BLOCKS as usize / 8]);
            batch.write(1, &[4; 4096]).unwrap();
            batch.write(3, &[5; 4096]).unwrap();
            assert_eq!(batch.write(4, &[0; 4096]), Err(EINVAL));
            assert_eq!(batch.write(2, &[0; 4096]), Err(ENOSPC));
        }
        assert!(fake.writes.is_empty());
        let mut batch = Batch::new(&mut fake, &mut tmp, [0; MAX_BLOCKS as usize / 8]);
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
            .stage();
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
        let mut batch = Batch::new(&mut fake, &mut tmp, [0; MAX_BLOCKS as usize / 8]);
        // 8,222 and 65,536 collide at the initial hash bucket.
        let homes = [65_535, 8_222, 65_536, MAX_BLOCKS - 1];
        for (home, byte) in homes.into_iter().zip([1, 2, 3, 4]) {
            batch.write(home, &[byte; 4096]).unwrap();
        }
        batch.overwrite_data(homes[2], &[5; 4096]).unwrap();
        batch.overwrite_data(homes[3], &[6; 4096]).unwrap();
        assert_eq!(&batch.keys[..batch.used], &homes);
        assert_eq!(batch.ordered[usize::from(u16::MAX) / 8], 0);
        assert_eq!(batch.ordered[65_536 / 8], 1);
        assert_eq!(batch.ordered[MAX_BLOCKS as usize / 8 - 1], 1 << 7);
        let mut actual = [0; 4096];
        for (home, byte) in homes.into_iter().zip([1, 2, 5, 6]) {
            batch.read(home, &mut actual).unwrap();
            assert_eq!(actual, [byte; 4096]);
        }
        assert_eq!(batch.read(MAX_BLOCKS, &mut actual), Err(EINVAL));
        assert_eq!(batch.overwrite_data(MAX_BLOCKS, &actual), Err(EINVAL));
    }
}
