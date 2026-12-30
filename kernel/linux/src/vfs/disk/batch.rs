//! Prepare a complete writeback before touching media. Reads see earlier
//! writes to the same block. ENOSPC or a bad inode drops the whole batch.
//! Journaled volumes use synchronous commit and checkpoint. A real I/O
//! failure keeps the disk dirty.
use super::{Block, Device, EINVAL, ENOSPC, Result, Volume};

const GROUP: usize = 32768;

// At most 16 MiB of file contents, plus partial blocks, directories,
// extent nodes and single-group metadata. The driver never DMA-maps this.
pub const STAGE_BLOCKS: usize = 5120;

pub(super) struct Batch<'a> {
    device: &'a mut dyn Device,
    storage: &'a mut [Block],
    locations: [u16; GROUP],
    keys: [u32; STAGE_BLOCKS],
    used: usize,
    ordered: Block,
}

impl<'a> Batch<'a> {
    pub(super) fn new(
        device: &'a mut dyn Device,
        storage: &'a mut [Block],
        ordered: Block,
    ) -> Self {
        Self {
            device,
            storage,
            locations: [0; GROUP],
            keys: [0; STAGE_BLOCKS],
            used: 0,
            ordered,
        }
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
        let index = *self.locations.get(block as usize).ok_or(EINVAL)?;
        if index != 0 {
            dst.copy_from_slice(&self.storage[usize::from(index - 1)]);
            Ok(())
        } else {
            self.device.read(block, dst)
        }
    }

    fn write(&mut self, block: u32, src: &Block) -> Result<()> {
        if u64::from(block) >= self.blocks() {
            return Err(EINVAL);
        }
        let location = self.locations.get_mut(block as usize).ok_or(EINVAL)?;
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
        writes: Vec<(u32, u8)>,
        flushes: usize,
    }

    impl Device for Fake {
        fn blocks(&self) -> u64 {
            4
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
            writes: Vec::new(),
            flushes: 0,
        };
        let mut tmp = [[0; 4096]; 2];
        {
            let mut batch = Batch::new(&mut fake, &mut tmp, [0; 4096]);
            batch.write(1, &[4; 4096]).unwrap();
            batch.write(3, &[5; 4096]).unwrap();
            assert_eq!(batch.write(4, &[0; 4096]), Err(EINVAL));
            assert_eq!(batch.write(2, &[0; 4096]), Err(ENOSPC));
        }
        assert!(fake.writes.is_empty());
        let mut batch = Batch::new(&mut fake, &mut tmp, [0; 4096]);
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
}
