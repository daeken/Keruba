//! All 4 KiB formats share one allocation engine. Checksummed volumes
//! have a 64-byte descriptor, optional online-growth reservations and an
//! optional internal journal. The inode decoder rejects indexed directories
//! even when the filesystem advertises support for them.
use super::{Block, EIO, EOPNOTSUPP, checksum::Checksums, get16, get32};

#[derive(Clone, Copy)]
pub(super) struct Format {
    pub(super) checksums: Option<Checksums>,
    pub(super) resize: bool,
    pub(super) journal: bool,
    pub(super) reserved_gdt: u16,
}

impl Format {
    pub(super) fn parse(sb: &[u8]) -> Result<Self, i32> {
        Self::profile(sb, 0)
    }

    pub(super) fn recovering(sb: &[u8]) -> Result<Self, i32> {
        let format = Self::profile(sb, super::journal::RECOVER)?;
        if !format.journal {
            return Err(EIO);
        }
        Ok(format)
    }

    fn profile(sb: &[u8], expected: u32) -> Result<Self, i32> {
        let compat = get32(sb, 0x5c);
        // None of the clean profiles include the recovery bit. XOR tests
        // its exact expected value without changing checksummed bytes.
        let incompat = get32(sb, 0x60) ^ expected;
        let ro = get32(sb, 0x64);
        let reserved_gdt = get16(sb, 0xce);
        let resize = compat & 0x10 != 0;
        let checksums = match (compat, incompat, ro, get16(sb, 0xfe)) {
            (0, 0x42, 0x63, 0 | 32) => None,
            (0x28 | 0x38 | 0x2c | 0x3c, 0x2c2 | 0x22c2, 0x46b, 64) => {
                Some(Checksums::from_super(sb).ok_or(EIO)?)
            }
            _ => return Err(EOPNOTSUPP),
        };
        if !resize && reserved_gdt != 0 || reserved_gdt > 1024 {
            return Err(EIO);
        }
        Ok(Self {
            checksums,
            resize,
            journal: compat & 4 != 0,
            reserved_gdt,
        })
    }

    pub(super) fn check_group(self, desc: &[u8; 64], inodes: u32) -> Result<(), i32> {
        if let Some(cs) = self.checksums {
            // Only the low words of the block numbers and counters are
            // needed on a single group. Exclude snapshots and lazy bitmaps.
            if !cs.verify_group(desc)
                || get32(desc, 20) != 0
                || desc[32..56].iter().any(|&v| v != 0)
                || get32(desc, 60) != 0
                || u32::from(get16(desc, 28)) > inodes
            {
                return Err(EIO);
            }
        } else if desc[20..32].iter().any(|&v| v != 0) {
            return Err(EIO);
        }
        Ok(())
    }

    pub(super) fn check_bitmaps(
        self,
        desc: &[u8; 64],
        blocks: &Block,
        inodes: &Block,
        count: u32,
    ) -> Result<(), i32> {
        if let Some(cs) = self.checksums {
            let unused = u32::from(get16(desc, 28));
            if !cs.verify_block_bitmap(desc, blocks)
                || !cs.verify_inode_bitmap(desc, inodes)
                || (count - unused..count).any(|bit| super::bit_set(inodes, bit))
            {
                return Err(EIO);
            }
        }
        Ok(())
    }
}
