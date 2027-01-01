//! A bounded internal JBD2 journal on ext4.
//!
//! The superblock backup of inode 8's inline extent root gives us the log
//! location even when other metadata needs replay. Check it against the live
//! inode and account for every journal block during allocation validation.
//! JBD2 numbers are big endian, unlike ext4.

use super::{
    BLOCK_SIZE, Device, EIO, EOPNOTSUPP, Inode, Map, S_IFMT, S_IFREG, checksum::crc32c, get16,
    get32,
};

mod commit;
mod plan;
mod recovery;
#[cfg(test)]
mod tests;

pub(super) const INO: u32 = 8;
pub(super) const RECOVER: u32 = 4;
// Recovery reserves one bit of a u16 journal offset for escaping. Keep
// this limit in sync with the verified planner, independent of home blocks.
const MAX_LOG_BLOCKS: u32 = 1 << 15;
const MAGIC: u32 = 0xc03b_3998;
const DESCRIPTOR: u32 = 1;
const COMMIT: u32 = 2;
const SUPER_V2: u32 = 4;
const REVOKE: u32 = 5;
const HEADER: usize = 12;
const TAG_SIZE: usize = 16;
const UUID_SIZE: usize = 16;
const ESCAPE: u32 = 1;
const SAME_UUID: u32 = 2;
const LAST: u32 = 8;
const CSUM_V3_64: u32 = 0x12;
const CSUM_V3_64_REVOKE: u32 = 0x13;
const CRC32C: u8 = 4;
const SUPER_SIZE: usize = 1024;
const SUPER_SUM: usize = 0xfc;

fn be(buf: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(buf[offset..offset + 4].try_into().unwrap())
}

fn set(buf: &mut [u8], offset: usize, value: u32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

fn checksum(seed: u32, buf: &[u8], offset: usize) -> u32 {
    let before = crc32c(seed, &buf[..offset]);
    crc32c(crc32c(before, &[0; 4]), &buf[offset + 4..])
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct Run {
    logical: u32,
    physical: u32,
    count: u32,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Journal {
    root: [u8; 60],
    runs: [Run; 4],
    pub(super) len: u32,
    uuid: [u8; 16],
    sequence: u32,
    start: u32,
    checksummed: bool,
}

impl Journal {
    pub(super) fn load(dev: &mut dyn Device, sb: &[u8], blocks: u32) -> Result<Self, i32> {
        if get32(sb, 0xe0) != INO
            || get32(sb, 0xe4) != 0
            || sb[0xd0..0xe0] != [0; 16]
            || sb[0xfd] != 1
            || get32(sb, 0x148) != 0
        {
            return Err(EOPNOTSUPP);
        }
        let size = get32(sb, 0x14c);
        let len = size / BLOCK_SIZE as u32;
        if !size.is_multiple_of(BLOCK_SIZE as u32)
            || !(1024..blocks).contains(&len)
            || len > MAX_LOG_BLOCKS
        {
            return Err(EIO);
        }
        let root: [u8; 60] = sb[0x10c..0x148].try_into().unwrap();
        if get16(&root, 6) != 0 {
            return Err(EOPNOTSUPP);
        }
        let map = Map::load(dev, &root, None, |block| (2..blocks).contains(&block))?;
        if map.sectors() != len * 8 {
            return Err(EIO);
        }
        let mut runs = [Run::default(); 4];
        let mut count = 0;
        for logical in 0..len {
            let Some((physical, false)) = map.physical(logical) else {
                return Err(EIO);
            };
            if count > 0 {
                let prev = &mut runs[count - 1];
                if prev.physical + prev.count == physical {
                    prev.count += 1;
                    continue;
                }
            }
            *runs.get_mut(count).ok_or(EIO)? = Run {
                logical,
                physical,
                count: 1,
            };
            count += 1;
        }
        for (i, run) in runs[..count].iter().enumerate() {
            if runs[..i].iter().any(|prev| {
                run.physical < prev.physical + prev.count
                    && prev.physical < run.physical + run.count
            }) {
                return Err(EIO);
            }
        }
        let uuid: [u8; 16] = sb[0x68..0x78].try_into().unwrap();
        let mut header = [0; BLOCK_SIZE];
        dev.read(runs[0].physical, &mut header)?;
        let h = &header[..SUPER_SIZE];
        if be(h, 0) != MAGIC
            || be(h, 4) != SUPER_V2
            || be(h, 8) != 0
            || be(h, 12) != BLOCK_SIZE as u32
            || be(h, 16) != len
            || be(h, 20) != 1
            || be(h, 28) >= len
            || be(h, 32) != 0
            || h[48..64] != uuid
            || be(h, 64) != 1
        {
            return Err(EIO);
        }
        if be(h, 36) != 0 || be(h, 44) != 0 || be(h, 72) != 0 || be(h, 76) != 0 || be(h, 84) != 0 {
            return Err(EOPNOTSUPP);
        }
        let checksummed = match be(h, 40) {
            0 if h[80] == 0 && be(h, SUPER_SUM) == 0 => false,
            CSUM_V3_64 | CSUM_V3_64_REVOKE if h[80] == CRC32C => {
                if checksum(!0, h, SUPER_SUM) != be(h, SUPER_SUM) {
                    return Err(EIO);
                }
                true
            }
            _ => return Err(EOPNOTSUPP),
        };
        Ok(Self {
            root,
            runs,
            len,
            uuid,
            sequence: be(h, 24),
            start: be(h, 28),
            checksummed,
        })
    }

    fn contains(&self, block: u32) -> bool {
        self.runs
            .iter()
            .any(|r| (r.physical..r.physical + r.count).contains(&block))
    }

    fn block(&self, logical: u32) -> Result<u32, i32> {
        self.runs
            .iter()
            .find(|r| (r.logical..r.logical + r.count).contains(&logical))
            .map(|r| r.physical + (logical - r.logical))
            .ok_or(EIO)
    }

    fn seed(&self) -> u32 {
        crc32c(!0, &self.uuid)
    }

    fn update_header(buf: &mut super::Block, sequence: u32, start: u32) {
        set(buf, 24, sequence);
        set(buf, 28, start);
        if be(buf, 40) == 0 {
            set(buf, 40, CSUM_V3_64);
        }
        buf[80] = CRC32C;
        set(buf, 88, u32::from(start == 0));
        let sum = checksum(!0, &buf[..SUPER_SIZE], SUPER_SUM);
        set(buf, SUPER_SUM, sum);
    }

    fn write_header(&mut self, dev: &mut dyn Device, sequence: u32, start: u32) -> Result<(), i32> {
        let mut buf = [0; BLOCK_SIZE];
        let block = self.block(0)?;
        dev.read(block, &mut buf)?;
        Self::update_header(&mut buf, sequence, start);
        dev.write(block, &buf)?;
        dev.flush()?;
        self.sequence = sequence;
        self.start = start;
        self.checksummed = true;
        Ok(())
    }

    pub(super) fn empty(&self) -> bool {
        self.start == 0
    }

    pub(super) fn validate(
        &self,
        inode: &Inode,
        mut claim: impl FnMut(u32) -> Result<(), i32>,
    ) -> Result<(), i32> {
        let meta = inode.metadata()?;
        if meta.mode & S_IFMT != S_IFREG
            || meta.links != 1
            || meta.size != u64::from(self.len) * BLOCK_SIZE as u64
            || inode.sectors() != self.len * 8
            || inode.payload() != self.root
        {
            return Err(EIO);
        }
        for run in self.runs {
            for block in run.physical..run.physical + run.count {
                claim(block)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod capacity_tests {
    use super::*;
    use crate::ext4::{Block, TEST_BLOCKS, put32};
    use std::collections::BTreeMap;

    #[derive(Default)]
    pub(super) struct SparseDisk(BTreeMap<u32, Block>);

    impl Device for SparseDisk {
        fn blocks(&self) -> u64 {
            u64::from(TEST_BLOCKS)
        }

        fn read(&mut self, block: u32, dst: &mut Block) -> Result<(), i32> {
            if block >= TEST_BLOCKS {
                return Err(EIO);
            }
            if let Some(bytes) = self.0.get(&block) {
                dst.copy_from_slice(bytes);
            } else {
                dst.fill(0);
            }
            Ok(())
        }

        fn write(&mut self, block: u32, src: &Block) -> Result<(), i32> {
            if block >= TEST_BLOCKS {
                return Err(EIO);
            }
            self.0.insert(block, *src);
            Ok(())
        }

        fn flush(&mut self) -> Result<(), i32> {
            Ok(())
        }
    }

    pub(super) fn fixture(len: u32) -> (SparseDisk, [u8; SUPER_SIZE]) {
        let mut disk = SparseDisk::default();
        let mut sb = [0; SUPER_SIZE];
        put32(&mut sb, 0xe0, INO);
        sb[0xfd] = 1;
        put32(&mut sb, 0x14c, len * BLOCK_SIZE as u32);
        let mut map = Map::new();
        for logical in 0..len {
            map.add_block(logical, logical + 2).unwrap();
        }
        map.encode_root(&mut sb[0x10c..0x148]);

        let mut header = [0; BLOCK_SIZE];
        set(&mut header, 0, MAGIC);
        set(&mut header, 4, SUPER_V2);
        set(&mut header, 12, BLOCK_SIZE as u32);
        set(&mut header, 16, len);
        set(&mut header, 20, 1);
        set(&mut header, 64, 1);
        disk.write(2, &header).unwrap();
        (disk, sb)
    }

    #[test]
    fn journal_length_stays_bounded_on_a_large_volume() {
        let (mut disk, sb) = fixture(MAX_LOG_BLOCKS);
        let log = Journal::load(&mut disk, &sb, TEST_BLOCKS).unwrap();
        assert_eq!(log.len, MAX_LOG_BLOCKS);
        assert_eq!(log.block(MAX_LOG_BLOCKS - 1), Ok(MAX_LOG_BLOCKS + 1));
        assert!(plan::layout(log.len, 1).is_some());

        let (mut disk, sb) = fixture(MAX_LOG_BLOCKS + 1);
        assert!(matches!(
            Journal::load(&mut disk, &sb, TEST_BLOCKS),
            Err(EIO)
        ));
        assert!(plan::layout(MAX_LOG_BLOCKS + 1, 1).is_none());
    }
}
