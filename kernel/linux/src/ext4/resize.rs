//! Allocation admission for inode 7 on the single-group ext4 profile.

use super::{BLOCK_SIZE, Device, EIO, INODE_SIZE, S_IFREG, get16, get32};

pub(super) const INO: u32 = 7;

const FIRST_RESERVED_GDT: u32 = 2;
const POINTER_SIZE: usize = size_of::<u32>();
const POINTERS: usize = BLOCK_SIZE / POINTER_SIZE;
const DIND_OFFSET: usize = 0x28 + 13 * POINTER_SIZE;
const RESIZE_SIZE: u64 = (POINTERS * POINTERS + POINTERS + 12) as u64 * BLOCK_SIZE as u64;

/// Validate the resize layout for a 4 KiB, single-group volume with a primary
/// superblock and one 64-byte group descriptor. The caller checks the inode
/// checksum, feature flags and geometry and supplies a claim that refuses
/// out-of-volume, unallocated or previously claimed blocks. It must discard
/// the claim set on error. A zero-block growth reserve still has its own
/// double-indirect block.
pub(super) fn validate(
    dev: &mut dyn Device,
    inode: &[u8],
    reserved: u16,
    mut claim: impl FnMut(u32) -> Result<(), i32>,
) -> Result<(), i32> {
    let reserved = usize::from(reserved);
    if inode.len() != INODE_SIZE || reserved > POINTERS {
        return Err(EIO);
    }
    let size = u64::from(get32(inode, 0x4)) | (u64::from(get32(inode, 0x6c)) << 32);
    let sectors = ((reserved + 1) * (BLOCK_SIZE / 512)) as u32;
    let extra = usize::from(get16(inode, 0x80));
    if get16(inode, 0) != (S_IFREG | 0o600)
        || get16(inode, 0x1a) != 1
        || get32(inode, 0x14) != 0
        || get32(inode, 0x1c) != sectors
        || get32(inode, 0x20) != 0
        || get32(inode, 0x68) != 0
        || get32(inode, 0x74) != 0
        || size != RESIZE_SIZE
        || !extra.is_multiple_of(4)
        || extra > INODE_SIZE - 0x80
        || inode[0x80 + extra.max(4)..].iter().any(|&byte| byte != 0)
        || inode[0x28..DIND_OFFSET].iter().any(|&byte| byte != 0)
        || get32(inode, DIND_OFFSET + POINTER_SIZE) != 0
    {
        return Err(EIO);
    }

    let reserved_end = FIRST_RESERVED_GDT + reserved as u32;
    let dind = get32(inode, DIND_OFFSET);
    if dind < reserved_end || u64::from(dind) >= dev.blocks() {
        return Err(EIO);
    }
    claim(dind)?;
    let mut block = [0; BLOCK_SIZE];
    dev.read(dind, &mut block)?;

    // e2fsprogs places the first primary reserved GDT block in DIND slot
    // one, after the one used descriptor block, with wraparound at 1024.
    for slot in 0..POINTERS {
        let offset = (slot + POINTERS - 1) % POINTERS;
        let expected = if offset < reserved {
            FIRST_RESERVED_GDT + offset as u32
        } else {
            0
        };
        if get32(&block, slot * POINTER_SIZE) != expected {
            return Err(EIO);
        }
    }

    // Each primary reservation is an indirect block for backup descriptor
    // blocks in other groups. With only group zero, all entries are zero.
    for reserved_block in FIRST_RESERVED_GDT..reserved_end {
        claim(reserved_block)?;
        dev.read(reserved_block, &mut block)?;
        if block.iter().any(|&byte| byte != 0) {
            return Err(EIO);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{SUPER, bit_set, put16, put32, tests::Disk};
    use super::*;
    use std::{collections::BTreeSet, env, fs, vec, vec::Vec};

    fn shape(reserved: u16, dind: u32) -> (Disk, [u8; INODE_SIZE]) {
        let mut disk = Disk::new(vec![0; (dind as usize + 1) * BLOCK_SIZE]);
        let mut inode = [0; INODE_SIZE];
        for (offset, value) in [(0, S_IFREG | 0o600), (0x1a, 1), (0x80, 32)] {
            put16(&mut inode, offset, value);
        }
        for (offset, value) in [
            (0x4, RESIZE_SIZE as u32),
            (0x1c, 8 * (u32::from(reserved) + 1)),
            (0x6c, (RESIZE_SIZE >> 32) as u32),
            (DIND_OFFSET, dind),
        ] {
            put32(&mut inode, offset, value);
        }
        for offset in 0..usize::from(reserved) {
            let slot = (offset + 1) % POINTERS;
            put32(
                disk.block(dind),
                slot * POINTER_SIZE,
                FIRST_RESERVED_GDT + offset as u32,
            );
        }
        (disk, inode)
    }

    #[test]
    fn claims_dind_and_every_reserved_block_even_when_the_table_wraps() {
        // Shapes from e2fsprogs 1.47.0 at 8, 16 and 128 MiB and from an
        // explicit 1024-block growth reservation.
        for (reserved, dind) in [(0, 19), (1, 20), (15, 34), (1024, 1043)] {
            let (mut disk, inode) = shape(reserved, dind);
            let mut claimed = Vec::new();
            validate(&mut disk, &inode, reserved, |block| {
                claimed.push(block);
                Ok(())
            })
            .unwrap();
            let expected = core::iter::once(dind).chain(2..2 + u32::from(reserved));
            assert!(claimed.into_iter().eq(expected));
            assert!(disk.writes.is_empty());
        }
    }

    #[test]
    fn refuses_invalid_inode_fields_and_noncanonical_indirect_lists() {
        let (mut disk, mut inode) = shape(1, 20);
        let claim = |_| Ok(());
        assert_eq!(validate(&mut disk, &inode[..128], 1, claim), Err(EIO));
        assert_eq!(validate(&mut disk, &inode, 1025, claim), Err(EIO));
        put32(&mut inode, DIND_OFFSET, 2);
        assert_eq!(validate(&mut disk, &inode, 1, claim), Err(EIO));
        put32(&mut inode, DIND_OFFSET, 20);
        put32(&mut inode, 0x28, 3);
        assert_eq!(validate(&mut disk, &inode, 1, claim), Err(EIO));
        put32(&mut inode, 0x28, 0);
        put32(disk.block(20), 0, 3);
        assert_eq!(validate(&mut disk, &inode, 1, claim), Err(EIO));
        put32(disk.block(20), 0, 0);
        put32(disk.block(20), 4, 3);
        assert_eq!(validate(&mut disk, &inode, 1, claim), Err(EIO));
        put32(disk.block(20), 4, 2);
        put32(disk.block(2), 0, 3);
        assert_eq!(validate(&mut disk, &inode, 1, claim), Err(EIO));
        assert!(disk.writes.is_empty());
    }

    #[test]
    fn claim_refusal_propagates_before_reading_the_refused_block() {
        let (mut disk, inode) = shape(1, 20);
        put32(disk.block(2), 0, 3);
        assert_eq!(
            validate(&mut disk, &inode, 1, |block| if block == 2 {
                Err(28)
            } else {
                Ok(())
            }),
            Err(28)
        );
        assert!(disk.writes.is_empty());
    }

    #[test]
    #[ignore = "requires KERUBA_EXT4_RESIZE_IMAGES with paths to real formatter images"]
    fn pinned_formatter_images_have_the_expected_reservations() {
        let paths = env::var_os("KERUBA_EXT4_RESIZE_IMAGES").unwrap();
        for path in env::split_paths(&paths) {
            let mut disk = Disk::new(fs::read(&path).unwrap());
            let sb = &disk.block(0)[SUPER..SUPER * 2];
            let blocks = get32(sb, 0x4);
            let inodes = get32(sb, 0);
            let reserved = get16(sb, 0xce);
            assert_eq!(get32(sb, 0x5c) & 0x14, 0x10, "{}", path.display());
            assert_eq!(get16(sb, 0xfe), 64);
            assert_eq!(get16(sb, 0x58), INODE_SIZE as u16);
            assert!(blocks <= get32(sb, 0x20));
            let group = disk.block(1);
            let block_bitmap = get32(group, 0);
            let inode_bitmap = get32(group, 4);
            let inode_table = get32(group, 8);
            let inode_offset = (INO as usize - 1) * INODE_SIZE;
            let inode = disk.block(inode_table)[inode_offset..inode_offset + INODE_SIZE].to_vec();
            let bitmap = disk.block(block_bitmap).to_vec();
            let mut claimed = BTreeSet::from([0, 1, block_bitmap, inode_bitmap]);
            claimed.extend(inode_table..inode_table + inodes / (BLOCK_SIZE / INODE_SIZE) as u32);
            let before = claimed.len();
            validate(&mut disk, &inode, reserved, |block| {
                if block < blocks && bit_set(&bitmap, block) && claimed.insert(block) {
                    Ok(())
                } else {
                    Err(EIO)
                }
            })
            .unwrap_or_else(|err| panic!("{} resize inode error {err}", path.display()));
            assert_eq!(claimed.len() - before, usize::from(reserved) + 1);
            assert!(disk.writes.is_empty());
        }
    }
}
