use super::*;
use crate::ext4::{
    Block, ENOSPC,
    tests::{Disk, image},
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

fn apply(volume: &mut Volume, dev: &mut Tracked, ino: u32, mode: u32, start: usize, end: usize) {
    let request = Reserve::new(mode, start as i64, (end - start) as i64).unwrap();
    let mut meta = volume.stat(dev, ino).unwrap();
    meta.size = request.size(meta.size);
    volume.reserve_range(dev, ino, meta, request).unwrap();
}

#[test]
fn punching_a_sparse_file_at_the_limit_only_releases_mapped_pages() {
    let (mut volume, mut dev, ino, mut meta) = fixture(b"head");
    let free = volume.free_blocks();
    let first = map(&volume, &mut dev, ino).physical(0);
    meta.size = MAX_FILE_BYTES;
    volume
        .edit_range(&mut dev, ino, meta, MAX_FILE_BYTES - 4, b"tail")
        .unwrap();
    assert_eq!(volume.free_blocks(), free - 1);

    apply(
        &mut volume,
        &mut dev,
        ino,
        3,
        BLOCK_SIZE,
        MAX_FILE_BYTES as usize,
    );
    let remaining = map(&volume, &mut dev, ino);
    assert_eq!(remaining.physical(0), first);
    assert_eq!(remaining.end_block(), 1);
    assert_eq!(volume.free_blocks(), free);
    assert_eq!(volume.stat(&mut dev, ino).unwrap().size, MAX_FILE_BYTES);
}

#[test]
fn validates_linux_modes_and_range_boundaries() {
    for mode in [2, 4, 5, 8, 18, 19, 32, u32::MAX] {
        assert_eq!(Reserve::new(mode, 0, 1), Err(EOPNOTSUPP));
    }
    for (offset, len) in [(-1, 1), (0, -1), (0, 0), (i64::MIN, i64::MAX)] {
        assert_eq!(Reserve::new(0, offset, len), Err(EINVAL));
    }
    assert_eq!(Reserve::new(0, i64::MAX, 1), Err(EFBIG));
    assert_eq!(Reserve::new(0, MAX_FILE_BYTES as i64, 1), Err(EFBIG));
    for mode in [0, 1, 3, 16, 17] {
        let request = Reserve::new(mode, MAX_FILE_BYTES as i64 - 1, 1).unwrap();
        assert_eq!(
            request.size(7),
            if mode & 1 != 0 { 7 } else { MAX_FILE_BYTES }
        );
    }
}

#[test]
fn keep_size_reservations_survive_growth_with_a_sparse_gap() {
    let (mut volume, mut dev, ino, meta) = fixture(b"head");
    let first = map(&volume, &mut dev, ino).physical(0).unwrap().0;
    dev.disk.block(first)[4..].fill(0x7b);
    let free = volume.free_blocks();

    apply(
        &mut volume,
        &mut dev,
        ino,
        1,
        5 * BLOCK_SIZE + 3,
        6 * BLOCK_SIZE + 8,
    );
    let kept = map(&volume, &mut dev, ino);
    assert_eq!(volume.stat(&mut dev, ino), Ok(meta));
    assert_eq!(volume.free_blocks(), free - 2);
    assert!(matches!(kept.physical(5), Some((_, true))));
    assert!(matches!(kept.physical(6), Some((_, true))));
    assert!(dev.overwrites.is_empty());

    let new_size = 3 * BLOCK_SIZE + 6;
    apply(&mut volume, &mut dev, ino, 0, new_size - 1, new_size);
    let grown = map(&volume, &mut dev, ino);
    assert_eq!(grown.physical(0), Some((first, false)));
    assert_eq!(grown.physical(1), None);
    assert_eq!(grown.physical(2), None);
    assert!(matches!(grown.physical(3), Some((_, true))));
    assert_eq!(grown.physical(5), kept.physical(5));
    assert_eq!(grown.physical(6), kept.physical(6));
    assert_eq!(volume.free_blocks(), free - 3);
    assert_eq!(dev.overwrites, [first]);
    volume.finish(&mut dev).unwrap();

    let reopened = Volume::open(&mut dev).unwrap();
    let mut actual = vec![0xff; new_size];
    assert_eq!(reopened.read(&mut dev, ino, 0, &mut actual), Ok(new_size));
    assert_eq!(&actual[..4], b"head");
    assert!(actual[4..].iter().all(|&byte| byte == 0));
    assert_eq!(map(&reopened, &mut dev, ino).physical(6), kept.physical(6));
}

#[test]
fn punch_releases_whole_pages_and_only_zeros_initialized_edges() {
    let (mut volume, mut dev, ino, meta) = fixture(&vec![0x61; 3 * BLOCK_SIZE - 5]);
    apply(
        &mut volume,
        &mut dev,
        ino,
        1,
        5 * BLOCK_SIZE,
        6 * BLOCK_SIZE,
    );
    let before = map(&volume, &mut dev, ino);
    let free = volume.free_blocks();
    let first = before.physical(0).unwrap().0;
    let last = before.physical(2).unwrap().0;

    apply(&mut volume, &mut dev, ino, 3, 7, 2 * BLOCK_SIZE + 11);
    let punched = map(&volume, &mut dev, ino);
    assert_eq!(punched.physical(0), Some((first, false)));
    assert_eq!(punched.physical(1), None);
    assert_eq!(punched.physical(2), Some((last, false)));
    assert_eq!(punched.physical(5), before.physical(5));
    assert_eq!(dev.overwrites, [first, last]);
    assert_eq!(volume.free_blocks(), free + 1);
    let mut expected = vec![0x61; meta.size as usize];
    expected[7..2 * BLOCK_SIZE + 11].fill(0);
    let mut actual = vec![0xff; expected.len()];
    assert_eq!(
        volume.read(&mut dev, ino, 0, &mut actual),
        Ok(expected.len())
    );
    assert_eq!(actual, expected);

    apply(
        &mut volume,
        &mut dev,
        ino,
        3,
        5 * BLOCK_SIZE,
        6 * BLOCK_SIZE,
    );
    assert_eq!(map(&volume, &mut dev, ino).physical(5), before.physical(5));
    apply(
        &mut volume,
        &mut dev,
        ino,
        3,
        2 * BLOCK_SIZE,
        meta.size as usize,
    );
    assert_eq!(map(&volume, &mut dev, ino).physical(2), Some((last, false)));
    apply(
        &mut volume,
        &mut dev,
        ino,
        3,
        2 * BLOCK_SIZE,
        7 * BLOCK_SIZE,
    );
    let through_eof = map(&volume, &mut dev, ino);
    assert_eq!(through_eof.physical(2), None);
    assert_eq!(through_eof.physical(5), before.physical(5));
    assert_eq!(volume.stat(&mut dev, ino), Ok(meta));
    assert_eq!(volume.free_blocks(), free + 2);
}

#[test]
fn zero_range_uses_unwritten_full_pages_and_allocates_a_partial_hole() {
    let mut expected = vec![0x73; 4 * BLOCK_SIZE + 15];
    expected[2 * BLOCK_SIZE..3 * BLOCK_SIZE].fill(0);
    let (mut volume, mut dev, ino, meta) = fixture(&expected);
    let before = map(&volume, &mut dev, ino);
    let free = volume.free_blocks();
    let full = before.physical(1).unwrap().0;
    let end = 2 * BLOCK_SIZE + 7;
    apply(&mut volume, &mut dev, ino, 17, 11, end);
    let after = map(&volume, &mut dev, ino);
    assert_eq!(after.physical(0), before.physical(0));
    assert_eq!(after.physical(1), Some((full, true)));
    assert!(matches!(after.physical(2), Some((_, true))));
    assert_eq!(after.physical(3), before.physical(3));
    assert_eq!(volume.stat(&mut dev, ino), Ok(meta));
    assert_eq!(dev.overwrites, [before.physical(0).unwrap().0]);
    assert_eq!(volume.free_blocks(), free - 1);
    assert!(dev.disk.block(full).iter().all(|&byte| byte == 0x73));

    expected[11..end].fill(0);
    let new_size = 7 * BLOCK_SIZE + 5;
    apply(&mut volume, &mut dev, ino, 16, new_size - 1, new_size);
    assert_eq!(volume.stat(&mut dev, ino).unwrap().size, new_size as u64);
    expected.resize(new_size, 0);
    let mut actual = vec![0xff; expected.len()];
    assert_eq!(
        volume.read(&mut dev, ino, 0, &mut actual),
        Ok(expected.len())
    );
    assert_eq!(actual, expected);
}

#[test]
fn reserve_enospc_leaves_extent_metadata_and_the_old_eof_tail_intact() {
    let (mut volume, mut dev, ino, meta) = fixture(b"data");
    let first = map(&volume, &mut dev, ino).physical(0).unwrap().0;
    dev.disk.block(first)[4..].fill(0x5a);
    let bitmap = volume.copy_block_bitmap().unwrap();
    let free = volume.free_blocks();
    let request = Reserve::new(0, 0, i64::from(free + 2) * BLOCK_BYTES as i64).unwrap();
    let larger = Metadata {
        size: request.size(meta.size),
        ..meta
    };
    assert_eq!(
        volume.reserve_range(&mut dev, ino, larger, request),
        Err(ENOSPC)
    );
    assert_eq!(volume.state, State::Dirty);
    assert_eq!(volume.stat(&mut dev, ino), Ok(meta));
    assert_eq!(volume.block_bitmap, bitmap);
    assert_eq!(volume.free_blocks(), free);
    assert!(dev.disk.writes.is_empty());
    assert!(dev.overwrites.is_empty());
    assert!(dev.disk.block(first)[4..].iter().all(|&byte| byte == 0x5a));
}
