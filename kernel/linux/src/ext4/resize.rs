//! Allocation admission for inode 7 on the ext4 resize-inode profile.

use super::{BLOCK_SIZE, Device, EIO, INODE_SIZE, S_IFREG, get16, get32};

pub(super) const INO: u32 = 7;

#[cfg(not(keruba_dynamic_disk))]
use super::groups::MAX_BACKUPS;
const POINTER_SIZE: usize = size_of::<u32>();
const POINTERS: usize = BLOCK_SIZE / POINTER_SIZE;
const DIND_OFFSET: usize = 0x28 + 13 * POINTER_SIZE;
const RESIZE_SIZE: u64 = (POINTERS * POINTERS + POINTERS + 12) as u64 * BLOCK_SIZE as u64;

/// Validate the resize layout for a 4 KiB volume with a contiguous descriptor
/// table. `backups` contains the absolute block numbers of the
/// backup superblocks, sorted in group order. The caller checks the inode
/// checksum, feature flags and geometry and supplies a claim that refuses
/// out-of-volume, unallocated or previously claimed blocks. It must discard
/// the claim set on error. A zero-block reserve still owns its DIND block.
pub(super) fn validate(
    dev: &mut dyn Device,
    inode: &[u8],
    reserved: u16,
    descriptor_blocks: u32,
    backups: &[u32],
    mut claim: impl FnMut(u32) -> Result<(), i32>,
) -> Result<(), i32> {
    let reserved = usize::from(reserved);
    #[cfg(not(keruba_dynamic_disk))]
    if backups.len() > MAX_BACKUPS {
        return Err(EIO);
    }
    if inode.len() != INODE_SIZE || reserved > POINTERS || backups.len() > POINTERS {
        return Err(EIO);
    }
    let size = u64::from(get32(inode, 0x4)) | (u64::from(get32(inode, 0x6c)) << 32);
    let sectors = ((1 + reserved * (1 + backups.len())) * (BLOCK_SIZE / 512)) as u32;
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

    let first_reserved = 1 + descriptor_blocks;
    let reserved_end = first_reserved + reserved as u32;
    let dind = get32(inode, DIND_OFFSET);
    let blocks = dev.blocks();
    if dind < reserved_end || u64::from(dind) >= blocks {
        return Err(EIO);
    }
    let mut next_start = reserved_end;
    for &start in backups {
        let end = start.checked_add(reserved_end).ok_or(EIO)?;
        if start < next_start || u64::from(end) > blocks || (start..end).contains(&dind) {
            return Err(EIO);
        }
        next_start = end;
    }
    claim(dind)?;
    let mut block = [0; BLOCK_SIZE];
    dev.read(dind, &mut block)?;

    // The DIND ring begins after the descriptors already in use.
    let first_slot = descriptor_blocks as usize % POINTERS;
    for slot in 0..POINTERS {
        let offset = (slot + POINTERS - first_slot) % POINTERS;
        let expected = if offset < reserved {
            first_reserved + offset as u32
        } else {
            0
        };
        if get32(&block, slot * POINTER_SIZE) != expected {
            return Err(EIO);
        }
    }

    // The primary reservations are indirect blocks. Their leaves are the
    // matching reservations in the sparse-super backup groups.
    for reserved_block in first_reserved..reserved_end {
        claim(reserved_block)?;
        dev.read(reserved_block, &mut block)?;
        for (slot, &start) in backups.iter().enumerate() {
            let backup = start.checked_add(reserved_block).ok_or(EIO)?;
            if get32(&block, slot * POINTER_SIZE) != backup {
                return Err(EIO);
            }
            claim(backup)?;
        }
        if block[backups.len() * POINTER_SIZE..]
            .iter()
            .any(|&byte| byte != 0)
        {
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

    const FIRST_RESERVED_GDT: u32 = 2;

    fn validate(
        dev: &mut dyn Device,
        inode: &[u8],
        reserved: u16,
        backups: &[u32],
        claim: impl FnMut(u32) -> Result<(), i32>,
    ) -> Result<(), i32> {
        super::validate(dev, inode, reserved, 1, backups, claim)
    }

    fn shape(reserved: u16, dind: u32, backups: &[u32]) -> (Disk, [u8; INODE_SIZE]) {
        let reserved_end = FIRST_RESERVED_GDT + u32::from(reserved);
        let last = backups
            .last()
            .map_or(dind + 1, |&start| (start + reserved_end).max(dind + 1));
        let mut disk = Disk::new(vec![0; last as usize * BLOCK_SIZE]);
        let mut inode = [0; INODE_SIZE];
        for (offset, value) in [(0, S_IFREG | 0o600), (0x1a, 1), (0x80, 32)] {
            put16(&mut inode, offset, value);
        }
        for (offset, value) in [
            (0x4, RESIZE_SIZE as u32),
            (
                0x1c,
                8 * (1 + u32::from(reserved) * (1 + backups.len() as u32)),
            ),
            (0x6c, (RESIZE_SIZE >> 32) as u32),
            (DIND_OFFSET, dind),
        ] {
            put32(&mut inode, offset, value);
        }
        for offset in 0..usize::from(reserved) {
            let slot = (offset + 1) % POINTERS;
            let primary = FIRST_RESERVED_GDT + offset as u32;
            put32(disk.block(dind), slot * POINTER_SIZE, primary);
            for (slot, &start) in backups.iter().enumerate() {
                put32(disk.block(primary), slot * POINTER_SIZE, start + primary);
            }
        }
        (disk, inode)
    }

    #[test]
    fn claims_dind_and_every_reserved_block_even_when_the_table_wraps() {
        // Shapes from e2fsprogs 1.47.0 at 8, 16 and 128 MiB and from an
        // explicit 1024-block growth reservation.
        for (reserved, dind) in [(0, 19), (1, 20), (15, 34), (1024, 1043)] {
            let (mut disk, inode) = shape(reserved, dind, &[]);
            let mut claimed = Vec::new();
            validate(&mut disk, &inode, reserved, &[], |block| {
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
        let (mut disk, mut inode) = shape(1, 20, &[]);
        let claim = |_| Ok(());
        assert_eq!(validate(&mut disk, &inode[..128], 1, &[], claim), Err(EIO));
        assert_eq!(validate(&mut disk, &inode, 1025, &[], claim), Err(EIO));
        put32(&mut inode, DIND_OFFSET, 2);
        assert_eq!(validate(&mut disk, &inode, 1, &[], claim), Err(EIO));
        put32(&mut inode, DIND_OFFSET, 20);
        put32(&mut inode, 0x28, 3);
        assert_eq!(validate(&mut disk, &inode, 1, &[], claim), Err(EIO));
        put32(&mut inode, 0x28, 0);
        put32(disk.block(20), 0, 3);
        assert_eq!(validate(&mut disk, &inode, 1, &[], claim), Err(EIO));
        put32(disk.block(20), 0, 0);
        put32(disk.block(20), 4, 3);
        assert_eq!(validate(&mut disk, &inode, 1, &[], claim), Err(EIO));
        put32(disk.block(20), 4, 2);
        put32(disk.block(2), 0, 3);
        assert_eq!(validate(&mut disk, &inode, 1, &[], claim), Err(EIO));
        assert!(disk.writes.is_empty());
    }

    #[test]
    fn claim_refusal_propagates_before_reading_the_refused_block() {
        let (mut disk, inode) = shape(1, 20, &[]);
        put32(disk.block(2), 0, 3);
        assert_eq!(
            validate(&mut disk, &inode, 1, &[], |block| if block == 2 {
                Err(28)
            } else {
                Ok(())
            }),
            Err(28)
        );
        assert!(disk.writes.is_empty());
    }

    #[test]
    fn claims_only_primary_and_sparse_backup_reservations_plus_dind() {
        let backups = [32, 96];
        let (mut disk, inode) = shape(2, 20, &backups);
        // A backup reservation is a leaf, so it need not contain pointers.
        disk.block(34)[0] = 0xaa;
        let mut claimed = BTreeSet::from([0, 1, 32, 33, 96, 97]);
        let mut resize = Vec::new();
        assert_eq!(
            validate(&mut disk, &inode, 2, &backups, |block| {
                if !claimed.insert(block) {
                    return Err(EIO);
                }
                resize.push(block);
                Ok(())
            }),
            Ok(())
        );
        assert_eq!(resize, [20, 2, 34, 98, 3, 35, 99]);
        assert_eq!(get32(&inode, 0x1c), 7 * (BLOCK_SIZE as u32 / 512));
        assert!(disk.writes.is_empty());

        let (mut disk, inode) = shape(0, 20, &backups);
        let mut resize = Vec::new();
        validate(&mut disk, &inode, 0, &backups, |block| {
            resize.push(block);
            Ok(())
        })
        .unwrap();
        assert_eq!(resize, [20]);
    }

    #[test]
    fn claims_all_five_sparse_super_copies_on_a_server_disk() {
        let backups = [32, 96, 160, 224, 288];
        let (mut disk, inode) = shape(1, 20, &backups);
        let mut resize = Vec::new();
        validate(&mut disk, &inode, 1, &backups, |block| {
            resize.push(block);
            Ok(())
        })
        .unwrap();
        assert_eq!(resize, [20, 2, 34, 98, 162, 226, 290]);
    }

    #[test]
    fn rejects_out_of_order_overlapping_or_out_of_device_backups() {
        let backups = [32, 96];
        let (mut disk, inode) = shape(2, 20, &backups);
        let no_claim = |_| panic!("invalid geometry must fail before claiming blocks");
        for invalid in [[96, 32], [32, 32], [3, 96], [32, 97], [32, u32::MAX]] {
            assert_eq!(validate(&mut disk, &inode, 2, &invalid, no_claim), Err(EIO));
        }
        assert_eq!(
            validate(&mut disk, &inode, 2, &[32, 64, 96], no_claim),
            Err(EIO)
        );
        let (mut disk, inode) = shape(2, 34, &backups);
        assert_eq!(validate(&mut disk, &inode, 2, &backups, no_claim), Err(EIO));
    }

    #[test]
    fn checks_every_backup_pointer_padding_sector_count_and_claim() {
        let backups = [32, 96];
        let (mut disk, mut inode) = shape(2, 20, &backups);
        let claim = |_| Ok(());
        put32(&mut inode, 0x1c, 3 * (BLOCK_SIZE as u32 / 512));
        assert_eq!(validate(&mut disk, &inode, 2, &backups, claim), Err(EIO));
        put32(&mut inode, 0x1c, 7 * (BLOCK_SIZE as u32 / 512));
        put32(disk.block(3), 4, 98);
        assert_eq!(validate(&mut disk, &inode, 2, &backups, claim), Err(EIO));
        put32(disk.block(3), 4, 99);
        put32(disk.block(3), 8, 100);
        assert_eq!(validate(&mut disk, &inode, 2, &backups, claim), Err(EIO));
        put32(disk.block(3), 8, 0);
        assert_eq!(
            validate(&mut disk, &inode, 2, &backups, |block| if block == 99 {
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
            let per_group = get32(sb, 0x20);
            let inodes_per_group = get32(sb, 0x28);
            let reserved = get16(sb, 0xce);
            assert_eq!(get32(sb, 0x5c) & 0x14, 0x10, "{}", path.display());
            assert_eq!(get16(sb, 0xfe), 64);
            assert_eq!(get16(sb, 0x58), INODE_SIZE as u16);
            assert_eq!(get32(sb, 0x64) & 1, 1);
            let groups = blocks.div_ceil(per_group);
            assert!((1..=4).contains(&groups));
            let backups: Vec<u32> = [1, 3]
                .into_iter()
                .filter(|&g| g < groups)
                .map(|g| g * per_group)
                .collect();
            let inode_table = get32(disk.block(1), 8);
            let inode_offset = (INO as usize - 1) * INODE_SIZE;
            let inode = disk.block(inode_table)[inode_offset..inode_offset + INODE_SIZE].to_vec();
            let mut claimed = BTreeSet::from([0, 1]);
            for &start in &backups {
                claimed.extend([start, start + 1]);
            }
            let mut bitmaps = Vec::new();
            let table_blocks = inodes_per_group / (BLOCK_SIZE / INODE_SIZE) as u32;
            for g in 0..groups as usize {
                let offset = g * 64;
                let group = &disk.block(1)[offset..offset + 64];
                let block_bitmap = get32(group, 0);
                let inode_bitmap = get32(group, 4);
                let inode_table = get32(group, 8);
                let block_uninit = get16(group, 0x12) & 2 != 0;
                claimed.extend([block_bitmap, inode_bitmap]);
                claimed.extend(inode_table..inode_table + table_blocks);
                bitmaps.push((block_uninit, disk.block(block_bitmap).to_vec()));
            }
            let before = claimed.len();
            validate(&mut disk, &inode, reserved, &backups, |block| {
                if block >= blocks {
                    return Err(EIO);
                }
                let number = (block / per_group) as usize;
                let local = block % per_group;
                let (uninit, bitmap) = &bitmaps[number];
                let allocated = if *uninit {
                    backups.contains(&(number as u32 * per_group))
                        && (FIRST_RESERVED_GDT..FIRST_RESERVED_GDT + u32::from(reserved))
                            .contains(&local)
                } else {
                    bit_set(bitmap, local)
                };
                if allocated && claimed.insert(block) {
                    Ok(())
                } else {
                    Err(EIO)
                }
            })
            .unwrap_or_else(|err| panic!("{} resize inode error {err}", path.display()));
            assert_eq!(
                claimed.len() - before,
                1 + usize::from(reserved) * (1 + backups.len())
            );
            assert!(disk.writes.is_empty());
        }
    }
}
