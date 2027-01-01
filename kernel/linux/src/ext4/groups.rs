//! Block groups in one descriptor block. Bitmap and inode tables can
//! reside outside their own groups (flex_bg). Only superblock copies,
//! descriptor tables and growth reservations have fixed locations.
mod geometry;

use super::*;
use geometry::Geometry;

pub(super) const DESC_BYTES: usize = 64;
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
    // A changed bitmap clears the corresponding lazy-init flag when written.
    #[cfg(keruba_dynamic_disk)]
    dirty_maps: u16,
}

impl Group {
    fn dirty_maps(self) -> u16 {
        #[cfg(keruba_dynamic_disk)]
        return self.dirty_maps;
        #[cfg(not(keruba_dynamic_disk))]
        UNINIT
    }
}

// sparse_super places copies in group 1 and powers of 3, 5 and 7.
#[cfg(keruba_dynamic_disk)]
const BACKUP_GROUPS: [u32; 8] = [1, 3, 5, 7, 9, 25, 27, 49];
#[cfg(not(keruba_dynamic_disk))]
const BACKUP_GROUPS: [u32; 5] = [1, 3, 5, 7, 9];
pub(super) const MAX_BACKUPS: usize = BACKUP_GROUPS.len();
const _: () = assert!(MAX_GROUPS <= BLOCK_SIZE / DESC_BYTES);

#[cfg_attr(any(test, not(keruba_dynamic_disk)), derive(Clone))]
pub(super) struct Groups {
    shape: Geometry,
    #[cfg(not(keruba_dynamic_disk))]
    entries: [Group; MAX_GROUPS],
    #[cfg(keruba_dynamic_disk)]
    entries: Vec<Group>,
    backups: [u32; MAX_BACKUPS],
}

fn descriptor(block: &Block, n: usize) -> &[u8; DESC_BYTES] {
    &block.as_chunks::<DESC_BYTES>().0[n]
}

impl Groups {
    pub(super) fn read(format: Format, sb: &[u8], descriptors: &Block) -> Result<Self, i32> {
        let blocks = get32(sb, 4);
        let per_group = get32(sb, 0x20);
        let ipg = get32(sb, 0x28);
        let inodes = get32(sb, 0);
        let shape = Geometry::new(blocks, per_group, inodes, ipg)?;
        #[cfg(not(keruba_dynamic_disk))]
        if inodes > MAX_INODES {
            return Err(EIO);
        }
        if per_group != get32(sb, 0x24) {
            return Err(EIO);
        }
        let count = shape.count();
        if count > MAX_GROUPS || (count > 1 && format.checksums.is_none()) {
            return Err(EOPNOTSUPP);
        }
        let mut groups = Self {
            shape,
            #[cfg(not(keruba_dynamic_disk))]
            entries: [Group::default(); MAX_GROUPS],
            #[cfg(keruba_dynamic_disk)]
            entries: heap_filled(count, Group::default())?,
            backups: BACKUP_GROUPS.map(|group| group * per_group),
        };
        for n in 0..count {
            let desc = descriptor(descriptors, n);
            let flags = get16(desc, 18);
            format.check_group(n as u32, desc, ipg)?;
            if flags & !(INODE_ZEROED | UNINIT) != 0
                || (n == 0 && flags & UNINIT != 0)
                || u32::from(get16(desc, 12)) > groups.block_count(n)?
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
                #[cfg(keruba_dynamic_disk)]
                dirty_maps: 0,
            };
        }
        Ok(groups)
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn try_copy(&self) -> Result<Self, i32> {
        Ok(Self {
            shape: self.shape,
            entries: heap_copy(&self.entries)?,
            backups: self.backups,
        })
    }

    pub(super) fn block_map_bytes(&self) -> usize {
        self.shape.count() * (self.shape.per_group() as usize / 8)
    }

    fn block_count(&self, n: usize) -> Result<u32, i32> {
        let span = self.shape.block_range(n).ok_or(EIO)?;
        Ok(span.end - span.start)
    }

    pub(super) fn inodes_per_group(&self) -> u32 {
        self.shape.ipg()
    }

    pub(super) fn backup_starts(&self) -> &[u32] {
        let copies = BACKUP_GROUPS.partition_point(|&group| (group as usize) < self.shape.count());
        &self.backups[..copies]
    }

    pub(super) fn overhead(&self, reserved: u16) -> u32 {
        self.shape.count() as u32 * (2 + self.shape.ipg() / INODES_PER_BLOCK)
            + (1 + self.backup_starts().len() as u32) * (2 + u32::from(reserved))
    }

    pub(super) fn inode_group(&self, ino: u32) -> Result<usize, i32> {
        self.shape.inode_location(ino).map(|(n, _)| n).ok_or(EIO)
    }

    pub(super) fn inode_block(&self, ino: u32) -> Result<u32, i32> {
        let (n, slot) = self.shape.inode_location(ino).ok_or(EIO)?;
        Ok(self.entries[n].table + slot / INODES_PER_BLOCK)
    }

    pub(super) fn data_hint(&self, ino: u32) -> Result<u32, i32> {
        let n = self.inode_group(ino)?;
        Ok(self.shape.block_range(n).ok_or(EIO)?.start.max(2))
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn mark_inode_changed(&mut self, ino: u32) -> Result<(), i32> {
        let group = self.inode_group(ino)?;
        self.entries[group].dirty_maps |= INODE_UNINIT;
        Ok(())
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn mark_block_changed(&mut self, block: u32) {
        let group = block / self.shape.per_group();
        self.entries[group as usize].dirty_maps |= BLOCK_UNINIT;
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn mark_block_bitmap_changes(&mut self, previous: &[u8], next: &[u8]) {
        let bytes = self.shape.per_group() as usize / 8;
        for ((old, new), group) in previous
            .chunks_exact(bytes)
            .zip(next.chunks_exact(bytes))
            .zip(self.entries.iter_mut())
        {
            if old != new {
                group.dirty_maps |= BLOCK_UNINIT;
            }
        }
    }

    #[cfg(keruba_dynamic_disk)]
    pub(super) fn clear_dirty_maps(&mut self) {
        for group in &mut self.entries {
            group.dirty_maps = 0;
        }
    }

    pub(super) fn dirs_mut(&mut self, ino: u32) -> Result<&mut u16, i32> {
        let n = self.inode_group(ino)?;
        Ok(&mut self.entries[n].dirs)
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
            || self.entries[..self.shape.count()].iter().any(|g| {
                block == g.block_map
                    || block == g.inode_map
                    || (g.table..g.table + self.shape.ipg() / INODES_PER_BLOCK).contains(&block)
            })
    }

    /// Reserve each static metadata block exactly once. Inode 7 owns the
    /// growth reservations, so the separate resize pass claims those.
    fn claims(&self, blocks: u32, reserved: u16) -> Result<ClaimedBlocks, i32> {
        let mut claimed = new_bitmap(self.block_map_bytes(), 0)?;
        let mut claim = |block: u32| {
            if block >= blocks || bit_set(&claimed, block) {
                return Err(EIO);
            }
            set_bit(&mut claimed, block, true);
            Ok(())
        };
        for first in core::iter::once(0).chain(self.backup_starts().iter().copied()) {
            if blocks.saturating_sub(first).min(self.shape.per_group()) < 2 + u32::from(reserved) {
                return Err(EIO);
            }
            claim(first)?;
            claim(first + 1)?;
        }
        for g in &self.entries[..self.shape.count()] {
            claim(g.block_map)?;
            claim(g.inode_map)?;
            let end = g
                .table
                .checked_add(self.shape.ipg() / INODES_PER_BLOCK)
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
        for n in 0..groups.shape.count() {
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
fn padded(map: &[u8], range: core::ops::Range<usize>) -> Block {
    let mut block = [0xff; BLOCK_SIZE];
    block[..range.len()].copy_from_slice(&map[range]);
    block
}

impl Volume {
    pub(super) fn load_maps(
        &mut self,
        dev: &mut dyn Device,
        descriptors: &Block,
    ) -> Result<ClaimedBlocks, i32> {
        let groups = &self.groups;
        let claimed = groups.claims(self.blocks, self.format.reserved_gdt)?;
        for n in 0..groups.shape.count() {
            let g = groups.entries[n];
            let desc = descriptor(descriptors, n);
            let flags = get16(desc, 18);
            let count = groups.block_count(n)?;
            let block_slot = groups.shape.block_slot(n).ok_or(EIO)?;
            let inode_slot = groups.shape.inode_slot(n).ok_or(EIO)?;
            let mut blocks = [0; BLOCK_SIZE];
            let mut inodes = [0; BLOCK_SIZE];
            if flags & BLOCK_UNINIT != 0 {
                // An uninitialized group has no allocated data. Its static
                // metadata can include other groups' tables and bitmaps.
                blocks = padded(&claimed, block_slot.clone());
                if groups
                    .backup_starts()
                    .contains(&(n as u32 * groups.shape.per_group()))
                {
                    for bit in 2..2 + u32::from(self.format.reserved_gdt) {
                        set_bit(&mut blocks, bit, true);
                    }
                }
                for bit in count..groups.shape.per_group() {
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
                    || (groups.shape.ipg() - unused..groups.shape.ipg())
                        .any(|bit| bit_set(&inodes, bit))
                {
                    return Err(EIO);
                }
            }
            if count_free(&blocks, count) != u32::from(get16(desc, 12))
                || count_free(&inodes, groups.shape.ipg()) != u32::from(get16(desc, 14))
                || (count..BITMAP_BITS).any(|bit| !bit_set(&blocks, bit))
                || (groups.shape.ipg()..BITMAP_BITS).any(|bit| !bit_set(&inodes, bit))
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
        let groups = &self.groups;
        let mut changed = false;
        dev.read(1, &mut table)?;
        let mut total = (0, 0);
        for n in 0..groups.shape.count() {
            let desc = &mut table.as_chunks_mut::<DESC_BYTES>().0[n];
            changed |= self.write_group_maps(dev, n, desc)?;
            total.0 += u32::from(get16(desc, 12));
            total.1 += u32::from(get16(desc, 14));
        }
        if total != (self.free_blocks, self.free_inodes) {
            return Err(EIO);
        }
        if changed {
            dev.write(1, &table)?;
        }
        Ok(())
    }

    fn write_group_maps(
        &self,
        dev: &mut dyn Device,
        n: usize,
        desc: &mut [u8; DESC_BYTES],
    ) -> Result<bool, i32> {
        let groups = &self.groups;
        let g = groups.entries[n];
        let dirty = g.dirty_maps();
        if dirty == 0 {
            return Ok(false);
        }
        if dirty & BLOCK_UNINIT != 0 {
            let blocks = padded(&self.block_bitmap, groups.shape.block_slot(n).ok_or(EIO)?);
            let free = count_free(&blocks, groups.block_count(n)?);
            put16(desc, 12, free as u16);
            if self
                .format
                .checksums
                .is_some_and(|cs| !cs.seal_block_bitmap(desc, &blocks))
            {
                return Err(EIO);
            }
            dev.write(g.block_map, &blocks)?;
        }
        if dirty & INODE_UNINIT != 0 {
            let inodes = padded(&self.inode_bitmap, groups.shape.inode_slot(n).ok_or(EIO)?);
            let free = count_free(&inodes, groups.shape.ipg());
            put16(desc, 14, free as u16);
            put16(desc, 16, g.dirs);
            if let Some(cs) = self.format.checksums {
                let unused = (0..groups.shape.ipg())
                    .rev()
                    .take_while(|&i| !bit_set(&inodes, i))
                    .count() as u16;
                let previous_unused = get16(desc, 28);
                put16(desc, 28, unused.min(previous_unused));
                if !cs.seal_inode_bitmap(desc, &inodes) {
                    return Err(EIO);
                }
            }
            dev.write(g.inode_map, &inodes)?;
        }
        // Publish each bitmap and its lazy-init flag together. Preserve
        // the other bitmap's state and the inode-table zeroing flag.
        let flags = get16(desc, 18);
        put16(desc, 18, flags & !dirty);
        if self
            .format
            .checksums
            .is_some_and(|cs| !cs.seal_group(n as u32, desc))
        {
            return Err(EIO);
        }
        Ok(true)
    }
}
