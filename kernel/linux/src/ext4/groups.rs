//! Block groups in one descriptor block. Bitmap and inode tables can
//! reside outside their own groups (flex_bg). Only superblock copies,
//! descriptor tables and growth reservations have fixed locations.
use super::*;

const DESC_BYTES: usize = 64;
const INODE_UNINIT: u16 = 1;
const BLOCK_UNINIT: u16 = 2;
const INODE_ZEROED: u16 = 4;
const UNINIT: u16 = INODE_UNINIT | BLOCK_UNINIT;

#[derive(Clone, Copy, Default)]
struct Group {
    block_map: u32,
    inode_map: u32,
    table: u32,
    dirs: u16,
}

#[derive(Clone)]
pub(super) struct Groups {
    count: usize,
    per_group: u32,
    pub(super) ipg: u32,
    entries: [Group; MAX_GROUPS],
    // sparse_super has copies at groups 1 and 3 in this profile.
    backups: [u32; 2],
}

fn descriptor(block: &Block, n: usize) -> &[u8; DESC_BYTES] {
    &block.as_chunks::<DESC_BYTES>().0[n]
}

impl Groups {
    pub(super) fn read(format: Format, sb: &[u8], descriptors: &Block) -> Result<Self, i32> {
        let blocks = get32(sb, 4);
        let per_group = get32(sb, 0x20);
        let ipg = get32(sb, 0x28);
        if !(MIN_BLOCKS..=MAX_BLOCKS).contains(&blocks)
            || !(256..=BITMAP_BITS).contains(&per_group)
            || !per_group.is_multiple_of(8)
            || per_group != get32(sb, 0x24)
            || !(INODES_PER_BLOCK..=BITMAP_BITS).contains(&ipg)
            || !ipg.is_multiple_of(INODES_PER_BLOCK)
        {
            return Err(EIO);
        }
        let count = blocks.div_ceil(per_group) as usize;
        if count > MAX_GROUPS || (count > 1 && format.checksums.is_none()) {
            return Err(EOPNOTSUPP);
        }
        if get32(sb, 0) != ipg * count as u32 {
            return Err(EIO);
        }
        let mut groups = Self {
            count,
            per_group,
            ipg,
            entries: [Group::default(); MAX_GROUPS],
            backups: [per_group, per_group * 3],
        };
        for n in 0..count {
            let desc = descriptor(descriptors, n);
            let flags = get16(desc, 18);
            format.check_group(n as u32, desc, ipg)?;
            if flags & !(INODE_ZEROED | UNINIT) != 0
                || (n == 0 && flags & UNINIT != 0)
                || u32::from(get16(desc, 12)) > groups.block_count(n, blocks)
                || u32::from(get16(desc, 14)) > ipg
                || u32::from(get16(desc, 16)) > ipg - u32::from(get16(desc, 14))
                || (flags & INODE_UNINIT != 0 && u32::from(get16(desc, 14)) != ipg)
            {
                return Err(EIO);
            }
            groups.entries[n] = Group {
                block_map: get32(desc, 0),
                inode_map: get32(desc, 4),
                table: get32(desc, 8),
                dirs: get16(desc, 16),
            };
        }
        Ok(groups)
    }

    fn block_count(&self, n: usize, blocks: u32) -> u32 {
        (blocks - n as u32 * self.per_group).min(self.per_group)
    }

    pub(super) fn backup_starts(&self) -> &[u32] {
        &self.backups[..self.count / 2]
    }

    pub(super) fn overhead(&self, reserved: u16) -> u32 {
        self.count as u32 * (2 + self.ipg / INODES_PER_BLOCK)
            + (1 + self.backup_starts().len() as u32) * (2 + u32::from(reserved))
    }

    pub(super) fn inode_group(&self, ino: u32) -> usize {
        ((ino - 1) / self.ipg) as usize
    }

    pub(super) fn inode_block(&self, ino: u32) -> u32 {
        self.entries[self.inode_group(ino)].table + ((ino - 1) % self.ipg) / INODES_PER_BLOCK
    }

    pub(super) fn data_hint(&self, ino: u32) -> u32 {
        (self.inode_group(ino) as u32 * self.per_group).max(2)
    }

    pub(super) fn dirs_mut(&mut self, ino: u32) -> &mut u16 {
        let n = self.inode_group(ino);
        &mut self.entries[n].dirs
    }

    pub(super) fn check_dirs(&self, observed: &[u16; MAX_GROUPS]) -> bool {
        self.entries
            .iter()
            .zip(observed)
            .all(|(g, &dirs)| g.dirs == dirs)
    }

    pub(super) fn metadata_block(&self, block: u32) -> bool {
        block < 2
            || self
                .backup_starts()
                .iter()
                .any(|&b| block == b || block == b + 1)
            || self.entries[..self.count].iter().any(|g| {
                block == g.block_map
                    || block == g.inode_map
                    || (g.table..g.table + self.ipg / INODES_PER_BLOCK).contains(&block)
            })
    }

    /// Reserve each static metadata block exactly once. Inode 7 owns the
    /// growth reservations, so the separate resize pass claims those.
    fn claims(&self, blocks: u32, reserved: u16) -> Result<AllocationMap, i32> {
        let mut claimed = [0; MAP_BYTES];
        let mut claim = |block: u32| {
            if block >= blocks || bit_set(&claimed, block) {
                return Err(EIO);
            }
            set_bit(&mut claimed, block, true);
            Ok(())
        };
        for first in core::iter::once(0).chain(self.backup_starts().iter().copied()) {
            if blocks.saturating_sub(first).min(self.per_group) < 2 + u32::from(reserved) {
                return Err(EIO);
            }
            claim(first)?;
            claim(first + 1)?;
        }
        for g in &self.entries[..self.count] {
            claim(g.block_map)?;
            claim(g.inode_map)?;
            let end = g
                .table
                .checked_add(self.ipg / INODES_PER_BLOCK)
                .ok_or(EIO)?;
            for block in g.table..end {
                claim(block)?;
            }
        }
        Ok(claimed)
    }
}

impl Format {
    /// Linux may journal changes to group counts without updating the two
    /// global counters. Recount from the final descriptor table before
    /// sealing a recovered superblock. Mount will check the actual bits.
    pub(super) fn free_counts(self, sb: &[u8], descriptors: &Block) -> Result<(u32, u32), i32> {
        let groups = Groups::read(self, sb, descriptors)?;
        let mut free_blocks = 0;
        let mut free_inodes = 0;
        for n in 0..groups.count {
            let desc = descriptor(descriptors, n);
            free_blocks += u32::from(get16(desc, 12));
            free_inodes += u32::from(get16(desc, 14));
        }
        Ok((free_blocks, free_inodes))
    }
}

// Group starts and per-group lengths are byte aligned, even when the last
// group is short. Keep a flat cache for the allocator and reconstruct a
// padded 4 KiB block for disk and checksum operations.
fn slot(n: usize, per_group: u32) -> core::ops::Range<usize> {
    let bytes = per_group as usize / 8;
    n * bytes..(n + 1) * bytes
}

fn padded(map: &AllocationMap, range: core::ops::Range<usize>) -> Block {
    let mut block = [0xff; BLOCK_SIZE];
    block[..range.len()].copy_from_slice(&map[range]);
    block
}

impl Volume {
    pub(super) fn load_maps(
        &mut self,
        dev: &mut dyn Device,
        descriptors: &Block,
    ) -> Result<AllocationMap, i32> {
        let groups = &self.groups;
        let claimed = groups.claims(self.blocks, self.format.reserved_gdt)?;
        for n in 0..groups.count {
            let g = groups.entries[n];
            let desc = descriptor(descriptors, n);
            let flags = get16(desc, 18);
            let count = groups.block_count(n, self.blocks);
            let block_slot = slot(n, groups.per_group);
            let inode_slot = slot(n, groups.ipg);
            let mut blocks = [0; BLOCK_SIZE];
            let mut inodes = [0; BLOCK_SIZE];
            if flags & BLOCK_UNINIT != 0 {
                // An uninitialized group has no allocated data. Its static
                // metadata can include other groups' tables and bitmaps.
                blocks = padded(&claimed, block_slot.clone());
                if groups
                    .backup_starts()
                    .contains(&(n as u32 * groups.per_group))
                {
                    for bit in 2..2 + u32::from(self.format.reserved_gdt) {
                        set_bit(&mut blocks, bit, true);
                    }
                }
                for bit in count..groups.per_group {
                    set_bit(&mut blocks, bit, true);
                }
            } else {
                dev.read(g.block_map, &mut blocks)?;
            }
            if flags & INODE_UNINIT != 0 {
                inodes[inode_slot.len()..].fill(0xff);
            } else {
                dev.read(g.inode_map, &mut inodes)?;
            }
            if let Some(cs) = self.format.checksums {
                let unused = u32::from(get16(desc, 28));
                if (flags & BLOCK_UNINIT == 0 && !cs.verify_block_bitmap(desc, &blocks))
                    || (flags & INODE_UNINIT == 0 && !cs.verify_inode_bitmap(desc, &inodes))
                    || (groups.ipg - unused..groups.ipg).any(|bit| bit_set(&inodes, bit))
                {
                    return Err(EIO);
                }
            }
            if count_free(&blocks, count) != u32::from(get16(desc, 12))
                || count_free(&inodes, groups.ipg) != u32::from(get16(desc, 14))
                || (count..BITMAP_BITS).any(|bit| !bit_set(&blocks, bit))
                || (groups.ipg..BITMAP_BITS).any(|bit| !bit_set(&inodes, bit))
            {
                return Err(EIO);
            }
            self.block_bitmap[block_slot.clone()].copy_from_slice(&blocks[..block_slot.len()]);
            self.inode_bitmap[inode_slot.clone()].copy_from_slice(&inodes[..inode_slot.len()]);
        }
        if (0..FIRST_INO - 1).any(|bit| !bit_set(&self.inode_bitmap, bit))
            || count_free(&self.inode_bitmap, self.inodes) != self.free_inodes
            || count_free(&self.block_bitmap, self.blocks) != self.free_blocks
        {
            return Err(EIO);
        }
        Ok(claimed)
    }

    pub(super) fn write_maps(&self, dev: &mut dyn Device) -> Result<(), i32> {
        let mut table = [0; BLOCK_SIZE];
        dev.read(1, &mut table)?;
        let groups = &self.groups;
        let mut total = (0, 0);
        for n in 0..groups.count {
            let g = groups.entries[n];
            let desc: &mut [u8] = &mut table.as_chunks_mut::<DESC_BYTES>().0[n];
            let blocks = padded(&self.block_bitmap, slot(n, groups.per_group));
            let inodes = padded(&self.inode_bitmap, slot(n, groups.ipg));
            let free_blocks = count_free(&blocks, groups.block_count(n, self.blocks));
            let free_inodes = count_free(&inodes, groups.ipg);
            total.0 += free_blocks;
            total.1 += free_inodes;
            put16(desc, 12, free_blocks as u16);
            put16(desc, 14, free_inodes as u16);
            put16(desc, 16, g.dirs);
            // Publish initialized bitmaps and their flags together in this
            // batch. Preserve the kernel's inode-table zeroing state.
            put16(desc, 18, get16(desc, 18) & !UNINIT);
            if let Some(cs) = self.format.checksums {
                let unused = (0..groups.ipg)
                    .rev()
                    .take_while(|&i| !bit_set(&inodes, i))
                    .count() as u16;
                put16(desc, 28, unused.min(get16(desc, 28)));
                if !cs.seal_block_bitmap(desc, &blocks)
                    || !cs.seal_inode_bitmap(desc, &inodes)
                    || !cs.seal_group(n as u32, desc)
                {
                    return Err(EIO);
                }
            }
            dev.write(g.block_map, &blocks)?;
            dev.write(g.inode_map, &inodes)?;
        }
        if total != (self.free_blocks, self.free_inodes) {
            return Err(EIO);
        }
        dev.write(1, &table)
    }
}
