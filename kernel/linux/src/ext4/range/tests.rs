use super::*;
use crate::ext4::{
    Attributes, MAX_BLOCKS, ROOT_INO, Reserve, Time, put16,
    tests::{Disk, image},
    xattr,
};
use std::{vec, vec::Vec};

struct Tracked {
    disk: Disk,
    overwrites: Vec<u32>,
}

impl Device for Tracked {
    fn blocks(&self) -> u64 {
        self.disk.blocks()
    }

    fn read(&mut self, block: u32, dst: &mut Block) -> Result<(), i32> {
        self.disk.read(block, dst)
    }

    fn write(&mut self, block: u32, src: &Block) -> Result<(), i32> {
        self.disk.write(block, src)
    }

    fn overwrite_data(&mut self, block: u32, src: &Block) -> Result<(), i32> {
        self.overwrites.push(block);
        self.disk.write(block, src)
    }

    fn flush(&mut self) -> Result<(), i32> {
        self.disk.flush()
    }
}

fn fixture(data: &[u8]) -> (Volume, Tracked, u32, Metadata) {
    let mut dev = Tracked {
        disk: image(256),
        overwrites: Vec::new(),
    };
    let mut volume = Volume::open(&mut dev).unwrap();
    volume.begin(&mut dev).unwrap();
    let meta = Metadata {
        mode: S_IFREG | 0o640,
        size: data.len() as u64,
        links: 1,
        atime: Time { sec: -9, nsec: 123 },
        ctime: Time {
            sec: 0x9000_0000,
            nsec: 456,
        },
        ..Metadata::default()
    };
    let ino = volume.create(&mut dev, meta, data).unwrap();
    dev.disk.writes.clear();
    let (staged, _) = volume.stage().unwrap();
    (staged, dev, ino, meta)
}

fn map(volume: &Volume, dev: &mut Tracked, ino: u32) -> Map {
    let inode = volume.inode(dev, ino).unwrap();
    volume
        .map(dev, ino, &inode, inode.metadata().unwrap())
        .unwrap()
}

#[test]
fn range_write_only_overwrites_changed_pages_and_keeps_inode_tail() {
    let mut expected = vec![0x5c; 3 * BLOCK_SIZE];
    let (mut volume, mut dev, ino, mut meta) = fixture(&expected);
    let before = map(&volume, &mut dev, ino);
    let (inode_block, _) = volume.inode_address(ino).unwrap();

    // Exercise the inode encoder's raw inline tail independently of format
    // admission. The small fixture has the classic superblock profile.
    let mut attrs = Attributes::EMPTY;
    attrs.set(b"user.flag", b"preserved", 0).unwrap();
    let mut inode = volume.inode(&mut dev, ino).unwrap();
    inode.set_attributes(&attrs).unwrap();
    let tail = inode.bytes()[xattr::TAIL_OFFSET..].to_vec();
    let birth_time = inode.bytes()[0x90..0x98].to_vec();
    volume.write_inode(&mut dev, ino, &inode).unwrap();
    dev.disk.writes.clear();

    let offset = BLOCK_SIZE - 2;
    let bytes = b"range";
    expected[offset..offset + bytes.len()].copy_from_slice(bytes);
    meta.mtime = Time {
        sec: 0xa000_0000,
        nsec: 998,
    };
    volume
        .edit_range(&mut dev, ino, meta, offset as u64, bytes)
        .unwrap();
    let after = map(&volume, &mut dev, ino);
    for logical in 0..3 {
        assert_eq!(after.physical(logical), before.physical(logical));
    }
    let pages = [before.physical(0).unwrap().0, before.physical(1).unwrap().0];
    assert_eq!(dev.overwrites, pages);
    assert_eq!(dev.disk.writes, [pages[0], pages[1], inode_block]);
    let inode = volume.inode(&mut dev, ino).unwrap();
    assert_eq!(inode.metadata(), Ok(meta));
    assert_eq!(&inode.bytes()[0x90..0x98], birth_time);
    assert_eq!(&inode.bytes()[xattr::TAIL_OFFSET..], tail);
    let mut actual = vec![0; expected.len()];
    assert_eq!(
        volume.read(&mut dev, ino, 0, &mut actual),
        Ok(expected.len())
    );
    assert_eq!(actual, expected);

    dev.disk.writes.clear();
    volume
        .edit_range(&mut dev, ino, meta, offset as u64, bytes)
        .unwrap();
    assert!(dev.disk.writes.is_empty());
}

#[test]
fn sparse_range_at_limit_and_truncate_scrub_both_eof_tails() {
    let (mut volume, mut dev, ino, mut meta) = fixture(b"head");
    let first = map(&volume, &mut dev, ino).physical(0).unwrap().0;
    dev.disk.block(first)[4..].fill(0x7b);
    let free = volume.free_blocks();
    meta.size = MAX_SIZE;
    volume
        .edit_range(&mut dev, ino, meta, MAX_SIZE - 3, &[0; 3])
        .unwrap();

    let mut ranges = Vec::new();
    volume
        .initialized_blocks(&mut dev, ino, |start, count| {
            ranges.push((start, count));
            Ok(())
        })
        .unwrap();
    assert_eq!(ranges, [(0, 1), (MAX_BLOCKS - 1, 1)]);
    assert_eq!(volume.free_blocks(), free - 1);
    assert_eq!(dev.overwrites, [first]);
    assert_eq!(&dev.disk.block(first)[..4], b"head");
    assert!(dev.disk.block(first)[4..].iter().all(|&byte| byte == 0));
    let mut tail = [0xff; 10];
    assert_eq!(volume.read(&mut dev, ino, MAX_SIZE - 5, &mut tail), Ok(5));
    assert_eq!(&tail[..5], &[0; 5]);
    assert_eq!(&tail[5..], &[0xff; 5]);

    meta.size = 2;
    volume.edit_range(&mut dev, ino, meta, 0, &[]).unwrap();
    assert_eq!(volume.free_blocks(), free);
    assert_eq!(dev.overwrites, [first, first]);
    meta.size = BLOCK_BYTES + 5;
    volume.edit_range(&mut dev, ino, meta, 0, &[]).unwrap();
    assert_eq!(volume.free_blocks(), free);
    volume.finish(&mut dev).unwrap();

    let reopened = Volume::open(&mut dev).unwrap();
    assert_eq!(reopened.stat(&mut dev, ino), Ok(meta));
    let mut actual = vec![0xff; meta.size as usize];
    assert_eq!(
        reopened.read(&mut dev, ino, 0, &mut actual),
        Ok(meta.size as usize)
    );
    assert_eq!(&actual[..2], b"he");
    assert!(actual[2..].iter().all(|&byte| byte == 0));
}

#[test]
fn partial_write_initializes_unwritten_extent_from_zero() {
    let (mut volume, mut dev, ino, meta) = fixture(&[0x7f; BLOCK_SIZE]);
    let physical = map(&volume, &mut dev, ino).physical(0).unwrap().0;
    let (inode_block, offset) = volume.inode_address(ino).unwrap();
    // Set ee_len to one unwritten block. Its allocated physical page has
    // nonzero contents that must never supply bytes to the new extent.
    put16(dev.disk.block(inode_block), offset + 0x38, 32769);
    assert_eq!(
        map(&volume, &mut dev, ino).physical(0),
        Some((physical, true))
    );
    volume.edit_range(&mut dev, ino, meta, 31, b"new").unwrap();
    assert_eq!(
        map(&volume, &mut dev, ino).physical(0),
        Some((physical, false))
    );
    assert_eq!(dev.overwrites, [physical]);
    let mut expected = [0; BLOCK_SIZE];
    expected[31..34].copy_from_slice(b"new");
    assert_eq!(dev.disk.block(physical), &expected);
}

#[test]
fn full_volume_write_can_split_an_in_file_reservation() {
    let (mut volume, mut dev, ino, mut meta) = fixture(&[]);
    for start in [0, 4, 8, 12] {
        let reserve = Reserve::new(0, start * BLOCK_BYTES as i64, 3 * BLOCK_BYTES as i64).unwrap();
        meta.size = reserve.size(meta.size);
        volume.reserve_range(&mut dev, ino, meta, reserve).unwrap();
    }
    let before = map(&volume, &mut dev, ino);
    assert!(before.nodes().is_empty());
    for logical in 0..3 {
        let (physical, unwritten) = before.physical(logical).unwrap();
        assert!(unwritten);
        // Allocated unwritten blocks may contain old physical bytes.
        dev.disk.block(physical).fill(0x7f);
    }

    let filler = vec![0x5a; volume.free_blocks() as usize * BLOCK_SIZE];
    let filler_meta = Metadata {
        size: filler.len() as u64,
        ..meta
    };
    volume.create(&mut dev, filler_meta, &filler).unwrap();
    assert_eq!(volume.free_blocks(), 0);
    let sectors = volume.allocated_sectors(&mut dev, ino).unwrap();

    let offset = BLOCK_BYTES + 3;
    assert_eq!(volume.edit_range(&mut dev, ino, meta, offset, b"X"), Ok(()));
    assert_eq!(volume.free_blocks(), 0);
    assert_eq!(volume.allocated_sectors(&mut dev, ino), Ok(sectors));
    volume.finish(&mut dev).unwrap();

    let reopened = Volume::open(&mut dev).unwrap();
    let after = map(&reopened, &mut dev, ino);
    for logical in 0..3 {
        assert_eq!(
            after.physical(logical),
            before.physical(logical).map(|(p, _)| (p, false))
        );
    }
    assert_eq!(after.physical(3), None);
    assert_eq!(after.physical(4), before.physical(4));
    assert_eq!(reopened.free_blocks(), 0);
    let mut actual = vec![0xff; meta.size as usize];
    let mut expected = vec![0; actual.len()];
    expected[offset as usize] = b'X';
    assert_eq!(
        reopened.read(&mut dev, ino, 0, &mut actual),
        Ok(expected.len())
    );
    assert_eq!(actual, expected);
}

#[test]
fn full_volume_failed_zeroout_plan_leaves_the_reservation_unchanged() {
    let (mut volume, mut dev, ino, mut meta) = fixture(&[]);
    let reserve = Reserve::new(0, 0, 3 * BLOCK_BYTES as i64).unwrap();
    meta.size = reserve.size(meta.size);
    volume.reserve_range(&mut dev, ino, meta, reserve).unwrap();
    let before = map(&volume, &mut dev, ino);
    let (first, _) = before.physical(0).unwrap();
    dev.disk.block(first).fill(0x7f);

    let filler = vec![0x5a; volume.free_blocks() as usize * BLOCK_SIZE];
    let filler_meta = Metadata {
        size: filler.len() as u64,
        ..meta
    };
    volume.create(&mut dev, filler_meta, &filler).unwrap();
    assert_eq!(volume.free_blocks(), 0);
    dev.disk.writes.clear();
    dev.overwrites.clear();

    // The expanded plan can include block zero, but it cannot allocate the
    // final byte in the next logical page. Neither plan may stage data.
    let data = vec![0x5c; 2 * BLOCK_SIZE + 1];
    let larger = Metadata {
        size: 3 * BLOCK_BYTES + 1,
        ..meta
    };
    assert_eq!(
        volume.edit_range(&mut dev, ino, larger, BLOCK_BYTES, &data),
        Err(ENOSPC)
    );
    assert!(dev.disk.writes.is_empty());
    assert!(dev.overwrites.is_empty());
    assert_eq!(volume.state, State::Dirty);
    assert_eq!(volume.stat(&mut dev, ino), Ok(meta));
    assert_eq!(volume.free_blocks(), 0);
    assert_eq!(map(&volume, &mut dev, ino).physical(0), Some((first, true)));
    assert!(dev.disk.block(first).iter().all(|&byte| byte == 0x7f));
}

#[test]
fn range_edits_allocate_and_reclaim_an_extent_leaf() {
    let (mut volume, mut dev, ino, mut meta) = fixture(b"a");
    let free = volume.free_blocks();
    for logical in [2, 4, 6, 8] {
        let offset = logical * BLOCK_BYTES;
        meta.size = offset + 1;
        volume
            .edit_range(&mut dev, ino, meta, offset, b"b")
            .unwrap();
    }
    let indexed = map(&volume, &mut dev, ino);
    assert_eq!(indexed.nodes().len(), 1);
    assert_eq!(volume.free_blocks(), free - 5);
    let first = indexed.physical(0);

    meta.size = BLOCK_BYTES;
    volume.edit_range(&mut dev, ino, meta, 0, &[]).unwrap();
    let inline = map(&volume, &mut dev, ino);
    assert!(inline.nodes().is_empty());
    assert_eq!(inline.physical(0), first);
    assert_eq!(volume.free_blocks(), free);
    volume.finish(&mut dev).unwrap();
    assert_eq!(
        Volume::open(&mut dev).unwrap().stat(&mut dev, ino),
        Ok(meta)
    );
}

#[test]
fn malformed_range_fails_before_staged_state_or_media_changes() {
    let (mut volume, mut dev, ino, meta) = fixture(b"data");
    let bitmap = volume.copy_block_bitmap().unwrap();
    let too_large = Metadata {
        size: MAX_SIZE + 1,
        ..meta
    };
    let unlinked = Metadata { links: 0, ..meta };
    assert_eq!(
        volume.edit_range(&mut dev, ino, too_large, 0, &[]),
        Err(EFBIG)
    );
    assert_eq!(
        volume.edit_range(&mut dev, ino, meta, u64::MAX, b"a"),
        Err(EFBIG)
    );
    assert_eq!(
        volume.edit_range(&mut dev, ino, meta, MAX_SIZE, b"a"),
        Err(EFBIG)
    );
    assert_eq!(
        volume.edit_range(&mut dev, ino, meta, meta.size, b"a"),
        Err(EINVAL)
    );
    assert_eq!(
        volume.edit_range(&mut dev, ino, unlinked, 0, b"a"),
        Err(EINVAL)
    );
    assert_eq!(
        volume.edit_range(&mut dev, ROOT_INO, meta, 0, &[]),
        Err(EINVAL)
    );
    assert!(dev.disk.writes.is_empty());
    assert_eq!(volume.state, State::Dirty);
    assert_eq!(volume.block_bitmap, bitmap);
    assert_eq!(volume.stat(&mut dev, ino), Ok(meta));
}

#[test]
fn insufficient_space_fails_before_any_blocks_are_written() {
    let (mut volume, mut dev, ino, mut meta) = fixture(b"data");
    let old = meta;
    let free = volume.free_blocks();
    let bitmap = volume.copy_block_bitmap().unwrap();
    let data = vec![0x5a; (free as usize + 1) * BLOCK_SIZE];
    meta.size += data.len() as u64;
    assert_eq!(
        volume.edit_range(&mut dev, ino, meta, old.size, &data),
        Err(crate::ext4::ENOSPC)
    );
    assert_eq!(volume.state, State::Dirty);
    assert_eq!(volume.block_bitmap, bitmap);
    assert_eq!(volume.free_blocks(), free);
    assert_eq!(volume.stat(&mut dev, ino), Ok(old));
    assert!(dev.disk.writes.is_empty());
    assert!(dev.overwrites.is_empty());
}
