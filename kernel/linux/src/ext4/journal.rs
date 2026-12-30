//! An internal JBD2 journal on a single-group ext4 filesystem.
//!
//! The superblock backup of inode 8's inline extent root gives us the log
//! location even when other metadata needs replay. Check it against the live
//! inode and account for every journal block during allocation validation.
//! JBD2 numbers are big endian, unlike ext4.

use super::{
    BLOCK_SIZE, Device, EIO, EOPNOTSUPP, Inode, Map, S_IFMT, S_IFREG, checksum::crc32c, get16,
    get32,
};

#[cfg(test)]
mod tests;

pub(super) const INO: u32 = 8;
const MAGIC: u32 = 0xc03b_3998;
const SUPER_V2: u32 = 4;
const CSUM_V3_64: u32 = 0x12;
const CRC32C: u8 = 4;
const SUPER_SIZE: usize = 1024;
const SUPER_SUM: usize = 0xfc;

fn be(buf: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(buf[offset..offset + 4].try_into().unwrap())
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
        if !size.is_multiple_of(BLOCK_SIZE as u32) || !(1024..blocks).contains(&len) {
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
            CSUM_V3_64 if h[80] == CRC32C => {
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
