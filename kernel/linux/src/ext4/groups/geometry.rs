//! Geometry and flat bitmap placement for ext4's low 32-bit counts.

use core::ops::Range;

macro_rules! group_geometry_source {
    ($item:ident, $methods:ident, $facts:ident) => {
        $item! { const MIN_BLOCKS: u32 = 2048; }
        $item! { const MAX_BITS_PER_GROUP: u32 = 32768; }
        $item! { const MIN_INODES: u32 = 256; }
        $item! { const EIO: i32 = 5; }

        $item! {
            #[derive(Clone, Copy)]
            pub(super) struct Geometry {
                blocks: u32,
                per_group: u32,
                inodes: u32,
                ipg: u32,
                count: usize,
            }
        }

        $item! {
            fn group_at(bit: u32, width: u32) -> (group: usize)
            [requires 16 <= width <= 32768,
             ensures group < 268435456, contains_bit(group as int, width as int, bit as int),
                     group as int + 1 == covering_groups(bit as int + 1, width as int),]
            {
                let group = (bit / width) as usize;
                $facts! { group_cut(bit, width, group); }
                group
            }
        }

        $item! {
            fn group_offset(width: u32, n: usize) -> (offset: u64)
            [requires width <= 32768, n <= 16777216,
             ensures offset as int == n as int * width as int, offset <= 549755813888,]
            {
                $facts! { small_product_bound(n as int, width as int); }
                (n as u64) * (width as u64)
            }
        }

        $item! {
            fn bitmap_range(n: usize, width: u32) -> (range: Range<usize>)
            [requires n < 16777216, 8 <= width <= 32768, width % 8 == 0,
                      (n as int + 1) * (width as int / 8) <= 536875007,
             ensures bitmap_span(n, width, range),]
            {
                let bytes = width / 8;
                let start = group_offset(bytes, n);
                let end = group_offset(bytes, n + 1);
                $facts! { adjacent_product(n as int, bytes as int); }
                Range { start: start as usize, end: end as usize }
            }
        }

        $item! {
            pub(super) fn descriptor_blocks(groups: usize) -> (blocks: usize)
            [requires 0 < groups <= 16777216,
             ensures blocks as int == (groups as int - 1) / 64 + 1, 1 <= blocks <= 262144,]
            {
                (groups - 1) / 64 + 1
            }
        }

        $item! {
            pub(super) fn descriptor_slot(group: usize) -> (slot: (usize, usize))
            [requires group < 16777216,
             ensures slot.0 as int == group as int / 64, slot.0 < 262144,
                     slot.1 as int == group as int % 64, slot.1 < 64,
                     slot.0 as int * 64 + slot.1 as int == group as int,]
            {
                $facts! { lemma_fundamental_div_mod(group as int, 64); }
                (group / 64, group % 64)
            }
        }

        $methods! {
            impl Geometry {
                #[allow(
                    clippy::manual_range_contains,
                    clippy::manual_is_multiple_of,
                    reason = "The linked verifier checks the same primitive arithmetic"
                )]
                pub(super) fn new(blocks: u32, per_group: u32, inodes: u32, ipg: u32)
                    -> (result: Result<Self, i32>)
                [ensures geometry_result(blocks, per_group, inodes, ipg, result),]
                {
                    if blocks < MIN_BLOCKS
                        || per_group < 256 || per_group > MAX_BITS_PER_GROUP || per_group % 8 != 0
                        || ipg < 16 || ipg > MAX_BITS_PER_GROUP || ipg % 16 != 0
                    {
                        return Err(EIO);
                    }
                    let count = group_at(blocks - 1, per_group) + 1;
                    $facts! { group_count_bound(blocks, per_group, count); }
                    let expected = group_offset(ipg, count);
                    $facts! {
                        assert(count as int == covering_groups(blocks as int, per_group as int));
                        assert(expected as int == covering_groups(blocks as int, per_group as int) * ipg as int);
                    }
                    if inodes < MIN_INODES || inodes as u64 != expected {
                        return Err(EIO);
                    }
                    Ok(Self { blocks, per_group, inodes, ipg, count })
                }

                pub(super) fn count(self) -> (out: usize)
                [ensures out == self.count,]
                { self.count }

                pub(super) fn per_group(self) -> (out: u32)
                [ensures out == self.per_group,]
                { self.per_group }

                pub(super) fn ipg(self) -> (out: u32)
                [ensures out == self.ipg,]
                { self.ipg }

                pub(super) fn block_range(self, n: usize) -> (result: Option<Range<u32>>)
                [requires valid(self), ensures blocks_result(self, n, result),]
                {
                    if n >= self.count {
                        return None;
                    }
                    let start = group_offset(self.per_group, n);
                    let next = group_offset(self.per_group, n + 1);
                    $facts! {
                        block_bounds(self, n);
                        adjacent_product(n as int, self.per_group as int);
                    }
                    let end = if next < self.blocks as u64 { next as u32 } else { self.blocks };
                    Some(Range { start: start as u32, end })
                }

                pub(super) fn block_slot(self, n: usize) -> (result: Option<Range<usize>>)
                [requires valid(self), ensures slot_result(self, n, self.per_group, result),]
                {
                    if n >= self.count {
                        return None;
                    }
                    $facts! {
                        bitmap_volume_bound(n as int, self.count as int, self.per_group as int, self.blocks as int);
                    }
                    Some(bitmap_range(n, self.per_group))
                }

                pub(super) fn inode_slot(self, n: usize) -> (result: Option<Range<usize>>)
                [requires valid(self), ensures inode_slot_result(self, n, result),]
                {
                    if n >= self.count {
                        return None;
                    }
                    $facts! {
                        adjacent_product(self.count as int - 1, self.ipg as int);
                        bitmap_volume_bound(n as int, self.count as int, self.ipg as int, self.inodes as int);
                    }
                    Some(bitmap_range(n, self.ipg))
                }

                /// Return the owning group and zero-based index in its inode table.
                pub(super) fn inode_location(self, ino: u32) -> (result: Option<(usize, u32)>)
                [requires valid(self), ensures inode_result(self, ino, result),]
                {
                    if ino == 0 || ino > self.inodes {
                        return None;
                    }
                    let bit = ino - 1;
                    let group = group_at(bit, self.ipg);
                    $facts! { inode_group_bound(self, bit, group); }
                    let first = group_offset(self.ipg, group);
                    $facts! {
                        assert(first as int <= bit as int);
                        assert((bit as int) - (first as int) < self.ipg as int);
                    }
                    Some((group, (bit as u64 - first) as u32))
                }
            }
        }
    };
}

macro_rules! rust_item {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ty:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ty $body
    };
    ($($item:tt)*) => { $($item)* };
}

macro_rules! rust_methods {
    (impl $owner:ty {
        $($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ty:ty)
          [$($contract:tt)*] $body:block)*
    }) => {
        impl $owner {
            $($(#[$attr])* $vis fn $name($($args)*) -> $ty $body)*
        }
    };
}

macro_rules! no_facts {
    ($($facts:tt)*) => {};
}

group_geometry_source!(rust_item, rust_methods, no_facts);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admits_exactly_the_supported_geometry_limits() {
        let single = Geometry::new(2048, 2048, 256, 256).unwrap();
        assert_eq!(
            (single.count(), single.per_group(), single.ipg()),
            (1, 2048, 256)
        );
        let four = Geometry::new(131072, 32768, 131072, 32768).unwrap();
        assert_eq!(four.count(), 4);
        assert_eq!(four.block_range(3), Some(98304..131072));
        assert_eq!(four.block_slot(3), Some(12288..16384));
        assert_eq!(four.inode_slot(3), Some(12288..16384));
        assert_eq!(four.inode_location(131072), Some((3, 32767)));

        let max = Geometry::new(524288, 32768, 131072, 8192).unwrap();
        assert_eq!(max.count(), 16);
        for group in 0..16 {
            let first_inode = group as u32 * 8192 + 1;
            assert_eq!(max.inode_location(first_inode), Some((group, 0)));
            assert_eq!(max.inode_location(first_inode + 8191), Some((group, 8191)));
            assert_eq!(
                max.block_slot(group),
                Some(group * 4096..(group + 1) * 4096),
            );
        }
        assert_eq!(max.block_range(15), Some(491520..524288));
        assert_eq!(max.inode_slot(15), Some(15360..16384));
        assert_eq!(max.block_range(16), None);
        assert_eq!(max.inode_slot(16), None);
    }

    #[test]
    fn short_final_group_keeps_the_full_bitmap_slot() {
        let geometry = Geometry::new(4109, 2048, 384, 128).unwrap();
        assert_eq!(geometry.count(), 3);
        assert_eq!(geometry.block_range(0), Some(0..2048));
        assert_eq!(geometry.block_range(1), Some(2048..4096));
        assert_eq!(geometry.block_range(2), Some(4096..4109));
        assert_eq!(geometry.block_range(3), None);
        assert_eq!(geometry.block_slot(1), Some(256..512));
        assert_eq!(geometry.block_slot(2), Some(512..768));
        assert_eq!(geometry.inode_slot(2), Some(32..48));
        assert_eq!(geometry.inode_location(128), Some((0, 127)));
        assert_eq!(geometry.inode_location(129), Some((1, 0)));
        assert_eq!(geometry.inode_location(385), None);
        assert_eq!(geometry.inode_location(0), None);
        assert_eq!(geometry.block_slot(usize::MAX), None);

        let short = Geometry::new(30721, 2048, 4096, 256).unwrap();
        assert_eq!(short.count(), 16);
        assert_eq!(short.block_range(15), Some(30720..30721));
        assert_eq!(short.block_slot(15), Some(3840..4096));
        assert_eq!(short.block_slot(16), None);
    }

    #[test]
    fn all_inode_slots_in_sixty_four_full_groups_are_addressable() {
        let geometry = Geometry::new(2097152, 32768, 2097152, 32768).unwrap();
        for group in 0..64 {
            let first = group as u32 * 32768 + 1;
            assert_eq!(geometry.inode_location(first), Some((group, 0)));
            assert_eq!(geometry.inode_location(first + 32767), Some((group, 32767)));
            assert_eq!(
                geometry.inode_slot(group),
                Some(group * 4096..(group + 1) * 4096)
            );
        }
        assert_eq!(geometry.inode_location(0), None);
        assert_eq!(geometry.inode_location(2097153), None);
        assert_eq!(geometry.inode_location(u32::MAX), None);
        assert_eq!(geometry.inode_slot(64), None);
    }

    #[test]
    fn descriptor_blocks_cover_the_whole_group_table() {
        for (groups, blocks) in [
            (1, 1),
            (64, 1),
            (65, 2),
            (128, 2),
            (129, 3),
            (511, 8),
            (512, 8),
        ] {
            assert_eq!(descriptor_blocks(groups), blocks);
            assert_eq!(descriptor_slot(groups - 1).0 + 1, blocks);
        }
        for group in 0..512 {
            let (block, slot) = descriptor_slot(group);
            assert_eq!(block * 64 + slot, group);
            assert!(slot < 64);
        }
        let full = Geometry::new(16_777_216, 32_768, 16_777_216, 32_768).unwrap();
        assert_eq!(full.count(), 512);
        assert_eq!(full.inode_location(16_777_216), Some((511, 32_767)));
        assert_eq!(full.inode_location(16_777_217), None);
        assert_eq!(full.inode_slot(511), Some(2_093_056..2_097_152));
        assert_eq!(full.block_slot(512), None);
    }

    #[test]
    fn rounds_the_last_group_without_wrapping_u32_coordinates() {
        let geometry = Geometry::new(u32::MAX, 32768, 131072 * 32752, 32752).unwrap();
        assert_eq!(geometry.count(), 131072);
        assert_eq!(geometry.block_range(131071), Some(0xffff8000..u32::MAX));
        assert_eq!(geometry.block_slot(131071), Some(0x1ffff000..0x20000000));
        let last = 131072 * 32752;
        assert_eq!(geometry.inode_location(last), Some((131071, 32751)));
        assert_eq!(geometry.inode_location(last + 1), None);
        assert_eq!(descriptor_blocks(131072), 2048);
        assert_eq!(descriptor_slot(131071), (2047, 63));
        let more_groups = Geometry::new(1048577, 2048, 131328, 256).unwrap();
        assert_eq!(more_groups.count(), 513);
        assert_eq!(more_groups.block_range(512), Some(1048576..1048577));
    }

    #[test]
    fn rejects_inconsistent_counts_and_alignment() {
        for (blocks, per_group, inodes, ipg) in [
            (2047, 2048, 256, 256),
            (524289, 32768, 131072, 8192),
            (524288, 32768, 131327, 8208),
            (524288, 32768, 524287, 32768),
            (524288, 32768, 524289, 32768),
            (524288, 32768, 524288, 32784),
            (2048, 0, 256, 256),
            (2048, 2049, 256, 256),
            (2048, 2048, 256, 255),
            (2048, 2048, 255, 256),
            (2048, 2048, 512, 256),
            (2049, 2048, 256, 256),
        ] {
            assert_eq!(
                Geometry::new(blocks, per_group, inodes, ipg).err(),
                Some(EIO)
            );
        }
        assert_eq!(
            Geometry::new(u32::MAX, 32768, u32::MAX, 32768).err(),
            Some(EIO)
        );
    }
}
