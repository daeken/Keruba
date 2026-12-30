//! CRC32C for the supported ext4 `metadata_csum` structures.
//!
//! The ext4 checksum format carries the running CRC directly, without a final
//! complement. The superblock has an independent starting CRC. Other records
//! use the filesystem seed, and file-specific records include the inode number
//! and its generation before the record bytes.

const BLOCK_SIZE: usize = 4096;
const GROUP_SIZE: usize = 64;
const INODE_SIZE: usize = 256;
const SUPER_SIZE: usize = 1024;
const SUPER_CSUM: usize = SUPER_SIZE - 4;
const GROUP_CSUM: usize = 0x1e;
const INODE_CSUM_LO: usize = 0x7c;
const INODE_CSUM_HI: usize = 0x82;
const EXTENT_CSUM: usize = BLOCK_SIZE - 4;
const EXTENTS_PER_LEAF: u16 = ((EXTENT_CSUM - 12) / 12) as u16;
const DIR_TAIL_PREFIX: [u8; 8] = [0, 0, 0, 0, 12, 0, 0, 0xde];
const METADATA_CSUM: u32 = 0x400;
const CSUM_SEED: u32 = 0x2000;

pub(super) const DIR_TAIL_SIZE: usize = 12;
pub(super) const DIR_DATA_LEN: usize = BLOCK_SIZE - DIR_TAIL_SIZE;

const fn crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut index = 0;
    while index < table.len() {
        let mut remainder = index as u32;
        let mut bit = 0;
        while bit < 8 {
            remainder = (remainder >> 1) ^ (0x82f6_3b78 & 0u32.wrapping_sub(remainder & 1));
            bit += 1;
        }
        table[index] = remainder;
        index += 1;
    }
    table
}

const CRC_TABLE: [u32; 256] = crc_table();

pub(super) fn crc32c(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc = (crc >> 8) ^ CRC_TABLE[((crc as u8) ^ byte) as usize];
    }
    crc
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Checksums {
    seed: u32,
    block_bitmap_len: usize,
    inode_bitmap_len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct InodeSeed(u32);

#[derive(Clone, Copy)]
struct BitmapFields {
    low: usize,
    high: usize,
}

const BLOCK_BITMAP: BitmapFields = BitmapFields {
    low: 0x18,
    high: 0x38,
};
const INODE_BITMAP: BitmapFields = BitmapFields {
    low: 0x1a,
    high: 0x3a,
};

impl Checksums {
    /// Obtain the seed and bitmap lengths from a verified 1024-byte superblock.
    pub(super) fn from_super(sb: &[u8]) -> Option<Self> {
        if !Self::verify_super(sb)
            || read32(sb, 0x18) != 2
            || read16(sb, 0x58) as usize != INODE_SIZE
            || read16(sb, 0xfe) as usize != GROUP_SIZE
        {
            return None;
        }
        let bitmap_len = |bits: u32| {
            (bits != 0 && bits.is_multiple_of(8) && bits <= (BLOCK_SIZE * 8) as u32)
                .then_some(bits as usize / 8)
        };
        let seed = if read32(sb, 0x60) & CSUM_SEED != 0 {
            read32(sb, 0x270)
        } else {
            crc32c(u32::MAX, &sb[0x68..0x78])
        };
        Some(Self {
            seed,
            block_bitmap_len: bitmap_len(read32(sb, 0x24))?,
            inode_bitmap_len: bitmap_len(read32(sb, 0x28))?,
        })
    }

    pub(super) fn verify_super(sb: &[u8]) -> bool {
        Self::has_crc_super(sb) && crc32c(u32::MAX, &sb[..SUPER_CSUM]) == read32(sb, SUPER_CSUM)
    }

    pub(super) fn seal_super(sb: &mut [u8]) -> bool {
        if !Self::has_crc_super(sb) {
            return false;
        }
        let checksum = crc32c(u32::MAX, &sb[..SUPER_CSUM]);
        write32(sb, SUPER_CSUM, checksum);
        true
    }

    fn has_crc_super(sb: &[u8]) -> bool {
        sb.len() == SUPER_SIZE
            && read16(sb, 0x38) == 0xef53
            && sb[0x175] == 1
            && read32(sb, 0x64) & METADATA_CSUM != 0
    }

    fn group_checksum(self, number: u32, desc: &[u8]) -> u16 {
        let group_seed = crc32c(self.seed, &number.to_le_bytes());
        zeroed_u16_checksum(group_seed, desc, GROUP_CSUM) as u16
    }

    pub(super) fn verify_group(self, number: u32, desc: &[u8]) -> bool {
        desc.len() == GROUP_SIZE && self.group_checksum(number, desc) == read16(desc, GROUP_CSUM)
    }

    /// Update the descriptor after writing both bitmap checksum fields.
    pub(super) fn seal_group(self, number: u32, desc: &mut [u8]) -> bool {
        if desc.len() != GROUP_SIZE {
            return false;
        }
        let checksum = self.group_checksum(number, desc);
        write16(desc, GROUP_CSUM, checksum);
        true
    }

    pub(super) fn verify_block_bitmap(self, desc: &[u8], bitmap: &[u8]) -> bool {
        self.verify_bitmap(desc, bitmap, self.block_bitmap_len, BLOCK_BITMAP)
    }

    pub(super) fn seal_block_bitmap(self, desc: &mut [u8], bitmap: &[u8]) -> bool {
        self.seal_bitmap(desc, bitmap, self.block_bitmap_len, BLOCK_BITMAP)
    }

    pub(super) fn verify_inode_bitmap(self, desc: &[u8], bitmap: &[u8]) -> bool {
        self.verify_bitmap(desc, bitmap, self.inode_bitmap_len, INODE_BITMAP)
    }

    pub(super) fn seal_inode_bitmap(self, desc: &mut [u8], bitmap: &[u8]) -> bool {
        self.seal_bitmap(desc, bitmap, self.inode_bitmap_len, INODE_BITMAP)
    }

    // Unlike the descriptor checksum, the bitmap checksum starts from the
    // filesystem seed directly. Its width includes the group's padding bits
    // when the last group is smaller than the usual group size.
    fn verify_bitmap(self, desc: &[u8], bitmap: &[u8], len: usize, fields: BitmapFields) -> bool {
        desc.len() == GROUP_SIZE
            && bitmap.len() == BLOCK_SIZE
            && crc32c(self.seed, &bitmap[..len]) == read_split32(desc, fields.low, fields.high)
    }

    fn seal_bitmap(self, desc: &mut [u8], bitmap: &[u8], len: usize, fields: BitmapFields) -> bool {
        if desc.len() != GROUP_SIZE || bitmap.len() != BLOCK_SIZE {
            return false;
        }
        let checksum = crc32c(self.seed, &bitmap[..len]);
        write16(desc, fields.low, checksum as u16);
        write16(desc, fields.high, (checksum >> 16) as u16);
        true
    }

    pub(super) fn inode_seed(self, ino: u32, generation: u32) -> InodeSeed {
        let with_ino = crc32c(self.seed, &ino.to_le_bytes());
        InodeSeed(crc32c(with_ino, &generation.to_le_bytes()))
    }

    fn inode_checksum(self, ino: u32, inode: &[u8]) -> (u32, bool) {
        let seed = self.inode_seed(ino, read32(inode, 0x64)).0;
        let has_high = read16(inode, 0x80) >= 4;
        let mut crc = crc32c(seed, &inode[..INODE_CSUM_LO]);
        crc = crc32c(crc, &[0; 2]);
        let suffix = &inode[INODE_CSUM_LO + 2..];
        let checksum = if has_high {
            zeroed_u16_checksum(crc, suffix, INODE_CSUM_HI - (INODE_CSUM_LO + 2))
        } else {
            crc32c(crc, suffix)
        };
        (checksum, has_high)
    }

    pub(super) fn verify_inode(self, ino: u32, inode: &[u8]) -> bool {
        if ino == 0 || inode.len() != INODE_SIZE {
            return false;
        }
        let (checksum, has_high) = self.inode_checksum(ino, inode);
        if has_high {
            checksum == read_split32(inode, INODE_CSUM_LO, INODE_CSUM_HI)
        } else {
            checksum as u16 == read16(inode, INODE_CSUM_LO)
        }
    }

    pub(super) fn seal_inode(self, ino: u32, inode: &mut [u8]) -> bool {
        if ino == 0 || inode.len() != INODE_SIZE {
            return false;
        }
        let (checksum, has_high) = self.inode_checksum(ino, inode);
        write16(inode, INODE_CSUM_LO, checksum as u16);
        if has_high {
            write16(inode, INODE_CSUM_HI, (checksum >> 16) as u16);
        }
        true
    }
}

impl InodeSeed {
    /// HTree roots checksum the occupied prefix and the eight-byte tail
    /// with its final checksum word zeroed. The unused index space between
    /// them does not participate in the CRC.
    pub(super) fn verify_index(self, block: &[u8; BLOCK_SIZE], end: usize) -> bool {
        if end > BLOCK_SIZE - 8 {
            return false;
        }
        // A Linux conversion from a linear directory can leave the old
        // dirent trailer's length/type in dt_reserved. Hash it verbatim.
        let prefix = crc32c(self.0, &block[..end]);
        let reserved = &block[BLOCK_SIZE - 8..BLOCK_SIZE - 4];
        let sum = crc32c(crc32c(prefix, reserved), &[0; 4]);
        sum == read32(block, BLOCK_SIZE - 4)
    }

    pub(super) fn verify_dir(self, block: &[u8]) -> bool {
        block.len() == BLOCK_SIZE
            && block[DIR_DATA_LEN..DIR_DATA_LEN + DIR_TAIL_PREFIX.len()] == DIR_TAIL_PREFIX
            && crc32c(self.0, &block[..DIR_DATA_LEN]) == read32(block, BLOCK_SIZE - 4)
    }

    /// Initialize the complete fake directory record at the end of the block.
    pub(super) fn seal_dir(self, block: &mut [u8]) -> bool {
        if block.len() != BLOCK_SIZE {
            return false;
        }
        let checksum = crc32c(self.0, &block[..DIR_DATA_LEN]);
        block[DIR_DATA_LEN..DIR_DATA_LEN + DIR_TAIL_PREFIX.len()].copy_from_slice(&DIR_TAIL_PREFIX);
        write32(block, BLOCK_SIZE - 4, checksum);
        true
    }

    fn is_extent_leaf(block: &[u8]) -> bool {
        block.len() == BLOCK_SIZE
            && read16(block, 0) == 0xf30a
            && read16(block, 4) == EXTENTS_PER_LEAF
            && read16(block, 6) == 0
    }

    pub(super) fn verify_extent(self, block: &[u8]) -> bool {
        Self::is_extent_leaf(block)
            && crc32c(self.0, &block[..EXTENT_CSUM]) == read32(block, EXTENT_CSUM)
    }

    pub(super) fn seal_extent(self, block: &mut [u8]) -> bool {
        if !Self::is_extent_leaf(block) {
            return false;
        }
        let checksum = crc32c(self.0, &block[..EXTENT_CSUM]);
        write32(block, EXTENT_CSUM, checksum);
        true
    }
}

fn zeroed_u16_checksum(crc: u32, bytes: &[u8], offset: usize) -> u32 {
    let crc = crc32c(crc, &bytes[..offset]);
    let crc = crc32c(crc, &[0; 2]);
    crc32c(crc, &bytes[offset + 2..])
}

fn read16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn read_split32(bytes: &[u8], low: usize, high: usize) -> u32 {
    u32::from(read16(bytes, low)) | (u32::from(read16(bytes, high)) << 16)
}

fn write16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn write32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn superblock() -> [u8; SUPER_SIZE] {
        let mut sb = [0; SUPER_SIZE];
        write32(&mut sb, 0x18, 2);
        write32(&mut sb, 0x24, (BLOCK_SIZE * 8) as u32);
        write32(&mut sb, 0x28, 256);
        write16(&mut sb, 0x38, 0xef53);
        write16(&mut sb, 0x58, INODE_SIZE as u16);
        write32(&mut sb, 0x64, METADATA_CSUM);
        sb[0x68..0x78].fill(0x5a);
        write16(&mut sb, 0xfe, GROUP_SIZE as u16);
        sb[0x175] = 1;
        assert!(Checksums::seal_super(&mut sb));
        sb
    }

    #[test]
    fn index_hashes_the_occupied_entries_and_actual_tail_only() {
        let mut block = [0; BLOCK_SIZE];
        let seed = InodeSeed(0x55aa55aa);
        block[..64].fill(0x31);
        block[BLOCK_SIZE - 8..BLOCK_SIZE - 4].copy_from_slice(&[12, 0, 0, 0xde]);
        let mut covered = [0x31; 72];
        covered[64..].copy_from_slice(&[12, 0, 0, 0xde, 0, 0, 0, 0]);
        write32(&mut block, BLOCK_SIZE - 4, crc32c(seed.0, &covered));
        assert!(seed.verify_index(&block, 64));
        block[64] ^= 1;
        assert!(seed.verify_index(&block, 64));
        for pos in [63, BLOCK_SIZE - 8, BLOCK_SIZE - 1] {
            block[pos] ^= 1;
            assert!(!seed.verify_index(&block, 64));
            block[pos] ^= 1;
        }
    }

    #[test]
    fn crc32c_carries_the_running_state_without_a_final_complement() {
        let check = crc32c(u32::MAX, b"123456789");
        assert_eq!(!check, 0xe306_9283);
        assert_eq!(crc32c(crc32c(u32::MAX, b"1234"), b"56789"), check);
    }

    #[test]
    fn seed_and_bitmap_lengths_come_from_the_verified_superblock() {
        let mut sb = superblock();
        let derived = Checksums::from_super(&sb).unwrap();
        assert_eq!(derived.seed, crc32c(u32::MAX, &[0x5a; 16]));
        assert_eq!(derived.block_bitmap_len, BLOCK_SIZE);
        assert_eq!(derived.inode_bitmap_len, 32);
        write32(&mut sb, 0x60, CSUM_SEED);
        write32(&mut sb, 0x270, 0x1234_5678);
        assert_eq!(Checksums::from_super(&sb), None);
        assert!(Checksums::seal_super(&mut sb));
        let explicit = Checksums::from_super(&sb).unwrap();
        assert_eq!(explicit.seed, 0x1234_5678);

        let mut group = [0; GROUP_SIZE];
        let mut bitmap = [0xab; BLOCK_SIZE];
        assert!(explicit.seal_block_bitmap(&mut group, &bitmap));
        assert!(explicit.seal_inode_bitmap(&mut group, &bitmap));
        assert!(explicit.seal_group(0, &mut group));
        assert!(explicit.verify_group(0, &group));
        bitmap[32] ^= 1;
        assert!(!explicit.verify_block_bitmap(&group, &bitmap));
        assert!(explicit.verify_inode_bitmap(&group, &bitmap));
        bitmap[31] ^= 1;
        assert!(!explicit.verify_inode_bitmap(&group, &bitmap));
        assert!(explicit.seal_inode_bitmap(&mut group, &bitmap));
        assert!(!explicit.verify_group(0, &group));
    }

    #[test]
    fn descriptor_checksums_bind_the_logical_group_number() {
        let cs = Checksums {
            seed: 0x1234_5678,
            block_bitmap_len: BLOCK_SIZE,
            inode_bitmap_len: 32,
        };
        let mut descriptor = [0; GROUP_SIZE];
        for (group, checksum) in [(0, 0x8cb3), (1, 0xa888), (3, 0xe0fe)] {
            assert!(cs.seal_group(group, &mut descriptor));
            assert_eq!(read16(&descriptor, GROUP_CSUM), checksum);
            assert!(cs.verify_group(group, &descriptor));
            assert!(!cs.verify_group(group ^ 1, &descriptor));
        }
        descriptor[63] ^= 1;
        assert!(!cs.verify_group(3, &descriptor));
        assert!(!cs.seal_group(3, &mut descriptor[..GROUP_SIZE - 1]));
    }

    #[test]
    fn bitmap_checksums_cover_only_the_configured_per_group_bytes() {
        let mut sb = superblock();
        write32(&mut sb, 0x24, 1024);
        write32(&mut sb, 0x28, 128);
        assert!(Checksums::seal_super(&mut sb));
        let cs = Checksums::from_super(&sb).unwrap();
        let mut descriptor = [0; GROUP_SIZE];
        let mut bitmap = [0xff; BLOCK_SIZE];
        assert!(cs.seal_block_bitmap(&mut descriptor, &bitmap));
        assert!(cs.seal_inode_bitmap(&mut descriptor, &bitmap));
        assert!(cs.seal_group(3, &mut descriptor));
        bitmap[128] ^= 1;
        assert!(cs.verify_block_bitmap(&descriptor, &bitmap));
        bitmap[127] ^= 1;
        assert!(!cs.verify_block_bitmap(&descriptor, &bitmap));
        bitmap[16] ^= 1;
        assert!(cs.verify_inode_bitmap(&descriptor, &bitmap));
        bitmap[15] ^= 1;
        assert!(!cs.verify_inode_bitmap(&descriptor, &bitmap));
    }

    #[test]
    fn inode_checksum_width_and_leaf_tails_are_independent() {
        let checksums = Checksums::from_super(&superblock()).unwrap();
        let mut inode = [0; INODE_SIZE];
        inode[INODE_CSUM_HI] = 0xab;
        assert!(checksums.seal_inode(14, &mut inode));
        assert_eq!(inode[INODE_CSUM_HI], 0xab);
        assert!(checksums.verify_inode(14, &inode));
        inode[INODE_CSUM_HI] ^= 1;
        assert!(!checksums.verify_inode(14, &inode));
        write16(&mut inode, 0x80, 4);
        assert!(checksums.seal_inode(14, &mut inode));
        assert!(checksums.verify_inode(14, &inode));
        assert!(!checksums.verify_inode(15, &inode));

        let seed = checksums.inode_seed(14, 0);
        let mut directory = [0; BLOCK_SIZE];
        assert!(seed.seal_dir(&mut directory));
        assert_eq!(&directory[DIR_DATA_LEN..DIR_DATA_LEN + 8], &DIR_TAIL_PREFIX);
        assert!(seed.verify_dir(&directory));
        assert!(!checksums.inode_seed(14, 1).verify_dir(&directory));
        directory[DIR_DATA_LEN + 7] = 0;
        assert!(!seed.verify_dir(&directory));

        let mut extent = [0; BLOCK_SIZE];
        write16(&mut extent, 0, 0xf30a);
        write16(&mut extent, 4, EXTENTS_PER_LEAF);
        assert!(seed.seal_extent(&mut extent));
        assert!(seed.verify_extent(&extent));
        extent[12] ^= 1;
        assert!(!seed.verify_extent(&extent));
    }

    /// Point at real mke2fs images with the platform's path-list separator.
    #[test]
    #[ignore = "requires KERUBA_EXT4_CHECKSUM_IMAGES"]
    fn e2fsprogs_metadata_checksums() {
        let paths = std::env::var_os("KERUBA_EXT4_CHECKSUM_IMAGES").unwrap();
        let mut checked_leaves = 0;
        let mut explicit_seed = false;
        let mut derived_seed = false;
        for path in std::env::split_paths(&paths) {
            let image = std::fs::read(path).unwrap();
            let sb: &[u8; SUPER_SIZE] = image[1024..2048].try_into().unwrap();
            let checksums = Checksums::from_super(sb).unwrap();
            let mut sealed = *sb;
            assert!(Checksums::seal_super(&mut sealed));
            assert_eq!(&sealed, sb);
            let uuid_crc = crc32c(u32::MAX, &sb[0x68..0x78]);
            if read32(sb, 0x60) & CSUM_SEED != 0 {
                explicit_seed |= uuid_crc != checksums.seed;
            } else {
                derived_seed = true;
            }

            let block = |n: u32| {
                let start = n as usize * BLOCK_SIZE;
                &image[start..start + BLOCK_SIZE]
            };
            let groups = read32(sb, 4).div_ceil(read32(sb, 0x20));
            assert!((1..=4).contains(&groups));
            let inodes_per_group = read32(sb, 0x28) as usize;
            let mut checked_dirs = 0;
            for number in 0..groups {
                let offset = number as usize * GROUP_SIZE;
                let group: &[u8; GROUP_SIZE] =
                    block(1)[offset..offset + GROUP_SIZE].try_into().unwrap();
                let group_flags = read16(group, 0x12);
                let block_bitmap = block(read32(group, 0));
                let inode_bitmap = block(read32(group, 4));
                let inode_table = read32(group, 8) as usize * BLOCK_SIZE;
                assert!(checksums.verify_group(number, group), "group {number}");
                let mut sealed = *group;
                if group_flags & 2 == 0 {
                    assert!(
                        checksums.verify_block_bitmap(group, block_bitmap),
                        "group {number}"
                    );
                    assert!(checksums.seal_block_bitmap(&mut sealed, block_bitmap));
                }
                if group_flags & 1 == 0 {
                    assert!(
                        checksums.verify_inode_bitmap(group, inode_bitmap),
                        "group {number}"
                    );
                    assert!(checksums.seal_inode_bitmap(&mut sealed, inode_bitmap));
                }
                assert!(checksums.seal_group(number, &mut sealed));
                assert_eq!(&sealed, group);
                if group_flags & 1 != 0 {
                    continue;
                }
                let first = number as usize * inodes_per_group;
                let count = (read32(sb, 0) as usize - first).min(inodes_per_group);
                for bit in 0..count {
                    let start = inode_table + bit * INODE_SIZE;
                    let inode: &[u8; INODE_SIZE] =
                        image[start..start + INODE_SIZE].try_into().unwrap();
                    let mode = read16(inode, 0);
                    if inode_bitmap[bit / 8] & (1 << (bit % 8)) == 0 || mode == 0 {
                        continue;
                    }
                    let ino = (first + bit + 1) as u32;
                    assert!(checksums.verify_inode(ino, inode), "inode {ino}");
                    let mut sealed = *inode;
                    assert!(checksums.seal_inode(ino, &mut sealed));
                    assert_eq!(&sealed, inode);
                    let flags = read32(inode, 0x20);
                    if flags & 0x80000 == 0 {
                        continue;
                    }
                    let root = &inode[0x28..0x64];
                    let count = read16(root, 2) as usize;
                    let depth = read16(root, 6);
                    let seed = checksums.inode_seed(ino, read32(inode, 0x64));
                    let linear_directory = mode & 0xf000 == 0x4000 && flags & 0x1000 == 0;
                    assert!(depth <= 1);
                    let mut check_directory = |extents: &[u8]| {
                        for i in 0..read16(extents, 2) as usize {
                            let record = 12 + 12 * i;
                            let address = read32(extents, record + 8);
                            let len = u32::from(read16(extents, record + 4));
                            for n in address..address + len {
                                assert!(seed.verify_dir(block(n)), "directory {ino} block {n}");
                                let mut sealed: [u8; BLOCK_SIZE] = block(n).try_into().unwrap();
                                assert!(seed.seal_dir(&mut sealed));
                                assert_eq!(sealed, block(n));
                                checked_dirs += 1;
                            }
                        }
                    };
                    if depth == 0 && linear_directory {
                        check_directory(root);
                    }
                    if depth == 1 {
                        for i in 0..count {
                            let leaf = block(read32(root, 12 + 12 * i + 4));
                            assert!(seed.verify_extent(leaf), "extent leaf of inode {ino}");
                            let mut sealed: [u8; BLOCK_SIZE] = leaf.try_into().unwrap();
                            assert!(seed.seal_extent(&mut sealed));
                            assert_eq!(sealed, leaf);
                            checked_leaves += 1;
                            if linear_directory {
                                check_directory(leaf);
                            }
                        }
                    }
                }
            }
            assert!(checked_dirs > 0);
        }
        if std::env::var_os("KERUBA_EXT4_CHECKSUM_REQUIRE_VARIANTS").is_some() {
            assert!(explicit_seed && derived_seed && checked_leaves > 0);
        }
    }
}
