use super::*;
use std::{env, fs, io::Write, vec, vec::Vec};

pub(crate) struct Disk {
    pub(crate) bytes: Vec<u8>,
    pub(crate) writes: Vec<u32>,
    pub(crate) flushes: usize,
    pub(crate) fail_next_write: bool,
    pub(crate) fail_next_flush: bool,
    #[cfg(feature = "server-root")]
    read_runs: Vec<(u32, usize)>,
}

impl Disk {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            writes: Vec::new(),
            flushes: 0,
            fail_next_write: false,
            fail_next_flush: false,
            #[cfg(feature = "server-root")]
            read_runs: Vec::new(),
        }
    }

    pub(crate) fn block(&mut self, block: u32) -> &mut [u8] {
        let start = block as usize * BLOCK_SIZE;
        &mut self.bytes[start..start + BLOCK_SIZE]
    }

    pub(crate) fn fs_state(&self) -> u16 {
        get16(&self.bytes, SUPER + 0x3a)
    }
}

impl Device for Disk {
    fn blocks(&self) -> u64 {
        (self.bytes.len() / BLOCK_SIZE) as u64
    }

    fn read(&mut self, block: u32, dst: &mut Block) -> Result<(), i32> {
        dst.copy_from_slice(self.block(block));
        Ok(())
    }

    #[cfg(feature = "server-root")]
    fn read_blocks(&mut self, first: u32, dst: &mut [Block]) -> Result<(), i32> {
        self.read_runs.push((first, dst.len()));
        let start = first as usize * BLOCK_SIZE;
        let end = start + dst.len() * BLOCK_SIZE;
        dst.as_flattened_mut()
            .copy_from_slice(&self.bytes[start..end]);
        Ok(())
    }

    fn write(&mut self, block: u32, src: &Block) -> Result<(), i32> {
        if core::mem::take(&mut self.fail_next_write) {
            return Err(EIO);
        }
        self.writes.push(block);
        self.block(block).copy_from_slice(src);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), i32> {
        if core::mem::take(&mut self.fail_next_flush) {
            return Err(EIO);
        }
        self.flushes += 1;
        Ok(())
    }
}

fn meta(mode: u16, size: usize, links: u16) -> Metadata {
    let time = Time {
        sec: 1_700_000_000,
        nsec: 0,
    };
    Metadata {
        mode,
        size: size as u64,
        links,
        atime: time,
        ctime: time,
        mtime: time,
        ..Metadata::default()
    }
}

pub(crate) fn image(inodes: u32) -> Disk {
    image_with_blocks(inodes, MIN_BLOCKS)
}

pub(crate) fn image_with_blocks(inodes: u32, blocks: u32) -> Disk {
    assert!((MIN_BLOCKS..=BITMAP_BITS).contains(&blocks));
    let mut dev = Disk::new(vec![0; blocks as usize * BLOCK_SIZE]);
    let root = 4 + inodes / INODES_PER_BLOCK;
    let free_blocks = blocks - (root + 1);
    let free_inodes = inodes - 10;
    let sb = &mut dev.block(0)[SUPER..SUPER * 2];
    for (offset, value) in [
        (0, inodes),
        (4, blocks),
        (0xc, free_blocks),
        (0x10, free_inodes),
        (0x18, 2),
        (0x1c, 2),
        (0x20, BITMAP_BITS),
        (0x24, BITMAP_BITS),
        (0x28, inodes),
        (0x30, 1_700_000_000),
        (0x4c, 1),
        (0x54, FIRST_INO),
        (0x60, 0x42),
        (0x64, 0x63),
    ] {
        put32(sb, offset, value);
    }
    for (offset, value) in [
        (0x38, 0xef53),
        (0x3a, 1),
        (0x58, INODE_SIZE as u16),
        (0x15c, 32),
        (0x15e, 32),
    ] {
        put16(sb, offset, value);
    }
    let group = dev.block(1);
    put32(group, 0, 2);
    put32(group, 4, 3);
    put32(group, 8, 4);
    put16(group, 12, free_blocks as u16);
    put16(group, 14, free_inodes as u16);
    put16(group, 16, 1);
    put16(group, 18, 4);
    for block in (0..=root).chain(blocks..BITMAP_BITS) {
        set_bit(dev.block(2), block, true);
    }
    for ino in (0..10).chain(inodes..BITMAP_BITS) {
        set_bit(dev.block(3), ino, true);
    }
    let root_record = meta(S_IFDIR | 0o755, BLOCK_SIZE, 2);
    let mut inode = Inode::new(root_record.ctime, 32, 1).unwrap();
    inode.set_metadata(root_record).unwrap();
    let mut map = Map::new();
    map.add_block(0, root).unwrap();
    inode.set_extent_payload(&map);
    dev.block(4)[INODE_SIZE..INODE_SIZE * 2].copy_from_slice(inode.bytes());
    blank_dir(dev.block(root), ROOT_INO, ROOT_INO);
    dev
}

fn blank_dir(dir: &mut [u8], ino: u32, parent: u32) {
    dir.fill(0);
    dir_entry(&mut dir[..12], ino, b".", 2);
    dir_entry(&mut dir[12..], parent, b"..", 2);
}

fn dir_entry(record: &mut [u8], ino: u32, name: &[u8], kind: u8) {
    put32(record, 0, ino);
    put16(record, 4, record.len() as u16);
    record[6] = name.len() as u8;
    record[7] = kind;
    record[8..8 + name.len()].copy_from_slice(name);
}

fn append_entry(dir: &mut [u8], ino: u32, name: &[u8], kind: u8) {
    let mut offset = 0;
    loop {
        let end = offset + usize::from(get16(dir, offset + 4));
        assert!(end > offset && end <= dir.len());
        if end == dir.len() {
            let used = (usize::from(dir[offset + 6]) + 8).next_multiple_of(4);
            let next = offset + used;
            put16(dir, offset + 4, used as u16);
            dir_entry(&mut dir[next..], ino, name, kind);
            break;
        }
        offset = end;
    }
}

#[test]
fn dirty_state_orders_writes_and_refuses_failed_mounts() {
    let mut dev = image(256);
    let mut volume = Volume::open(&mut dev).unwrap();
    assert_eq!(
        volume.create(&mut dev, meta(S_IFREG, 1, 1), b"a"),
        Err(EROFS)
    );
    volume.begin(&mut dev).unwrap();
    assert_eq!(dev.fs_state(), 0);
    assert_eq!(dev.writes.as_slice(), &[0]);
    assert_eq!(dev.flushes, 1);
    assert!(matches!(Volume::open(&mut dev), Err(EIO)));
    let ino = volume.create(&mut dev, meta(S_IFREG, 1, 1), b"a").unwrap();
    assert!(volume.inode_allocated(ino));
    assert_eq!(volume.free_inodes(), 245);
    assert_ne!(dev.writes.last(), Some(&2));
    volume.sync(&mut dev).unwrap();
    assert_eq!(&dev.writes[dev.writes.len() - 4..], &[2, 3, 1, 0]);
    assert_eq!(dev.fs_state(), 0);
    volume.remove(&mut dev, ino).unwrap();
    volume.finish(&mut dev).unwrap();
    assert_eq!(dev.fs_state(), 1);
    assert_eq!(Volume::open(&mut dev).unwrap().free_inodes(), 246);

    volume.begin(&mut dev).unwrap();
    dev.fail_next_write = true;
    assert_eq!(volume.create(&mut dev, meta(S_IFREG, 1, 1), b"a"), Err(EIO));
    assert_eq!(volume.finish(&mut dev), Err(EIO));
    assert_eq!(dev.fs_state(), 0);
    assert!(matches!(Volume::open(&mut dev), Err(EIO)));
}

#[test]
fn checks_bitmap_geometry_and_rejects_metadata_aliases() {
    let mut dev = image(512);
    assert_eq!(Volume::open(&mut dev).unwrap().inodes(), 512);
    let sb = &mut dev.block(0)[SUPER..SUPER * 2];
    put32(sb, 0x64, 0x463);
    assert!(matches!(Volume::open(&mut dev), Err(EOPNOTSUPP)));
    put32(dev.block(0), SUPER + 0x64, 0x63);
    set_bit(dev.block(2), BITMAP_BITS - 1, false);
    assert!(matches!(Volume::open(&mut dev), Err(EIO)));
    set_bit(dev.block(2), BITMAP_BITS - 1, true);
    put32(dev.block(4), INODE_SIZE + 0x28 + 12 + 8, 4);
    assert!(matches!(Volume::open(&mut dev), Err(EIO)));
    assert!(dev.writes.is_empty());
}

#[test]
fn timestamp_words_survive_a_metadata_update_and_reopen() {
    let mut dev = image(256);
    let slot = &mut dev.block(4)[INODE_SIZE..2 * INODE_SIZE];
    for (offset, value) in [
        (0x8, (-12i32) as u32),
        (0x8c, 345_678_901 << 2),
        (0xc, 0xffff_ffff),
        (0x84, (999_999_999 << 2) | 3),
        (0x10, 0x8000_0010),
        (0x88, (123_456_789 << 2) | 1),
        (0x24, 0x0102_0304),
        (0x90, 0x6701_1234),
        (0x94, (17 << 2) | 1),
        (0x98, 0x1234_0000),
    ] {
        put32(slot, offset, value);
    }
    put16(slot, 0x78, 0x1234);
    let mut expected = slot.to_vec();
    let mut volume = Volume::open(&mut dev).unwrap();
    let mut metadata = volume.stat(&mut dev, ROOT_INO).unwrap();
    assert_eq!(metadata.uid, 0x1234_0000);
    assert_eq!(
        metadata.atime,
        Time {
            sec: -12,
            nsec: 345_678_901
        }
    );
    assert_eq!(
        metadata.ctime,
        Time {
            sec: 0x2_ffff_ffff,
            nsec: 999_999_999
        }
    );
    assert_eq!(
        metadata.mtime,
        Time {
            sec: 0x8000_0010,
            nsec: 123_456_789
        }
    );
    metadata.mtime.nsec = 1;
    put32(&mut expected, 0x88, (1 << 2) | 1);

    volume.begin(&mut dev).unwrap();
    volume.set_metadata(&mut dev, ROOT_INO, metadata).unwrap();
    volume.finish(&mut dev).unwrap();
    let reopened = Volume::open(&mut dev).unwrap();
    assert_eq!(reopened.stat(&mut dev, ROOT_INO), Ok(metadata));
    assert_eq!(&dev.block(4)[INODE_SIZE..2 * INODE_SIZE], expected);
}

#[test]
fn timestamp_encoding_handles_signed_seconds_and_all_epoch_bits() {
    for (sec, base, epoch) in [
        (-0x8000_0000, 0x8000_0000, 0),
        (-1, 0xffff_ffff, 0),
        (0, 0, 0),
        (0x7fff_ffff, 0x7fff_ffff, 0),
        (0x8000_0000, 0x8000_0000, 1),
        (0x1_0000_0000, 0, 1),
        (0x1_8000_0000, 0x8000_0000, 2),
        (0x2_0000_0000, 0, 2),
        (0x2_8000_0000, 0x8000_0000, 3),
        (0x3_7fff_ffff, 0x7fff_ffff, 3),
    ] {
        let time = Time {
            sec,
            nsec: 999_999_999,
        };
        let metadata = Metadata {
            atime: time,
            mtime: time,
            ctime: time,
            ..meta(S_IFREG, 0, 1)
        };
        let mut inode = Inode::new(time, 32, 1).unwrap();
        inode.set_metadata(metadata).unwrap();
        inode.set_extent_payload(&Map::new());
        for (offset, extra) in [(0x8, 0x8c), (0xc, 0x84), (0x10, 0x88), (0x90, 0x94)] {
            assert_eq!(get32(inode.bytes(), offset), base);
            assert_eq!(get32(inode.bytes(), extra), (999_999_999 << 2) | epoch);
        }
        assert_eq!(inode.metadata(), Ok(metadata));
    }
}

#[test]
fn a_short_inode_tail_grows_only_to_hold_a_changed_timestamp() {
    let mut dev = image(256);
    let slot = &mut dev.block(4)[INODE_SIZE..2 * INODE_SIZE];
    slot[0x80..].fill(0);
    put32(slot, 0x8, u32::MAX);
    let mut inode = Inode::from_bytes(slot);
    let mut metadata = inode.metadata().unwrap();
    assert_eq!(metadata.atime, Time { sec: -1, nsec: 0 });
    inode.set_metadata(metadata).unwrap();
    assert_eq!(inode.bytes(), slot);

    metadata.ctime.nsec = 1;
    inode.set_metadata(metadata).unwrap();
    assert_eq!(get16(inode.bytes(), 0x80), 8);
    assert_eq!(get32(inode.bytes(), 0x84), 4);
    assert_eq!(&inode.bytes()[0x88..], &slot[0x88..]);
    assert_eq!(inode.metadata(), Ok(metadata));

    metadata.atime.sec = 0x8000_0000;
    inode.set_metadata(metadata).unwrap();
    assert_eq!(get16(inode.bytes(), 0x80), 16);
    assert_eq!(get32(inode.bytes(), 0x8c), 1);
    assert_eq!(inode.metadata(), Ok(metadata));
}

#[test]
fn invalid_timestamps_are_rejected_before_changing_inode_bytes() {
    let mut dev = image(256);
    let mut volume = Volume::open(&mut dev).unwrap();
    volume.begin(&mut dev).unwrap();
    let metadata = volume.stat(&mut dev, ROOT_INO).unwrap();
    let writes = dev.writes.len();
    for (atime, errno) in [
        (
            Time {
                sec: -0x8000_0001,
                nsec: 0,
            },
            EOVERFLOW,
        ),
        (
            Time {
                sec: 0x3_8000_0000,
                nsec: 0,
            },
            EOVERFLOW,
        ),
        (
            Time {
                sec: 0,
                nsec: 1_000_000_000,
            },
            EINVAL,
        ),
    ] {
        let invalid = Metadata { atime, ..metadata };
        assert_eq!(volume.set_metadata(&mut dev, ROOT_INO, invalid), Err(errno));
        assert_eq!(volume.stat(&mut dev, ROOT_INO), Ok(metadata));
        assert_eq!(dev.writes.len(), writes);
    }
    volume.finish(&mut dev).unwrap();
    put32(dev.block(4), INODE_SIZE + 0x8c, 1_000_000_000 << 2);
    assert!(matches!(Volume::open(&mut dev), Err(EIO)));
}

#[test]
fn sparse_data_and_index_blocks_are_reclaimed_on_shrink() {
    let mut dev = image(256);
    let mut volume = Volume::open(&mut dev).unwrap();
    let free = volume.free_blocks();
    volume.begin(&mut dev).unwrap();
    let mut data = vec![0; 683 * BLOCK_SIZE + 5];
    for block in (0..=682).step_by(2) {
        data[block * BLOCK_SIZE] = 0xab;
    }
    let mut regular = meta(S_IFREG | 0o640, data.len(), 2);
    regular.uid = 0x12_3456;
    regular.gid = 0x89_abcd;
    regular.mtime.sec = 0x8000_0000;
    volume.create_at(&mut dev, 255, regular, &data).unwrap();
    assert_eq!(volume.allocated_sectors(&mut dev, 255).unwrap(), 344 * 8);
    assert_eq!(volume.free_blocks(), free - 344);
    assert_eq!(volume.stat(&mut dev, 255).unwrap(), regular);
    let mut copied = vec![0x99; data.len()];
    assert_eq!(
        volume.read(&mut dev, 255, 0, &mut copied).unwrap(),
        data.len()
    );
    assert_eq!(copied, data);
    let mut ranges = Vec::new();
    volume
        .initialized_blocks(&mut dev, 255, |start, count| {
            ranges.push((start, count));
            Ok(())
        })
        .unwrap();
    assert_eq!(ranges.len(), 342);
    assert_eq!(ranges[341], (682, 1));
    regular.links = 1;
    volume.set_metadata(&mut dev, 255, regular).unwrap();
    assert_eq!(volume.stat(&mut dev, 255).unwrap().links, 1);
    regular.size = 3;
    volume.replace(&mut dev, 255, regular, b"abc").unwrap();
    assert_eq!(volume.free_blocks(), free - 1);
    volume.remove(&mut dev, 255).unwrap();
    assert_eq!(volume.free_blocks(), free);
    let ino = volume.create(&mut dev, meta(S_IFREG, 1, 1), b"x").unwrap();
    assert_eq!(ino, FIRST_INO);
    volume.remove(&mut dev, ino).unwrap();
    volume.finish(&mut dev).unwrap();
    assert_eq!(Volume::open(&mut dev).unwrap().free_blocks(), free);
}

#[test]
fn materialized_zero_blocks_round_trip_and_can_be_punched() {
    let mut dev = image(256);
    let mut volume = Volume::open(&mut dev).unwrap();
    let free = volume.free_blocks();
    volume.begin(&mut dev).unwrap();
    let zeroes = [0; 3 * BLOCK_SIZE];
    let regular = meta(S_IFREG, zeroes.len(), 1);
    volume
        .create_at_with_blocks(&mut dev, FIRST_INO, regular, &zeroes, |block| block == 1)
        .unwrap();
    volume
        .replace(&mut dev, FIRST_INO, regular, &zeroes)
        .unwrap();
    volume
        .initialized_blocks(&mut dev, FIRST_INO, |block, len| {
            assert_eq!((block, len), (1, 1));
            Ok(())
        })
        .unwrap();
    assert_eq!(volume.free_blocks(), free - 1);
    volume
        .replace_with_blocks(&mut dev, FIRST_INO, regular, &zeroes, |_| false)
        .unwrap();
    volume
        .initialized_blocks(&mut dev, FIRST_INO, |_, _| panic!("hole was materialized"))
        .unwrap();
    assert_eq!(volume.free_blocks(), free);
}

#[test]
fn symlink_boundary_and_inode_exhaustion() {
    let mut dev = image(256);
    let mut volume = Volume::open(&mut dev).unwrap();
    let free = volume.free_blocks();
    volume.begin(&mut dev).unwrap();
    let short = [b's'; 59];
    let long = [b'l'; 60];
    let ino = volume
        .create(&mut dev, meta(S_IFLNK | 0o777, short.len(), 1), &short)
        .unwrap();
    assert_eq!(volume.allocated_sectors(&mut dev, ino).unwrap(), 0);
    volume
        .replace(&mut dev, ino, meta(S_IFLNK | 0o777, long.len(), 1), &long)
        .unwrap();
    let mut target = [0; 60];
    assert_eq!(volume.read(&mut dev, ino, 0, &mut target).unwrap(), 60);
    assert_eq!(target, long);
    assert_eq!(volume.allocated_sectors(&mut dev, ino).unwrap(), 8);
    volume
        .replace(&mut dev, ino, meta(S_IFLNK | 0o777, short.len(), 1), &short)
        .unwrap();
    assert_eq!(volume.free_blocks(), free);
    for expected in FIRST_INO + 1..=256 {
        assert_eq!(
            volume.create(&mut dev, meta(S_IFREG, 0, 1), &[]),
            Ok(expected)
        );
    }
    assert_eq!(
        volume.create(&mut dev, meta(S_IFREG, 0, 1), &[]),
        Err(ENOSPC)
    );
    volume.remove(&mut dev, 256).unwrap();
    assert_eq!(volume.create(&mut dev, meta(S_IFREG, 0, 1), &[]), Ok(256));
}

#[test]
fn block_exhaustion_keeps_old_data_and_can_be_retried() {
    let mut dev = image(256);
    let mut volume = Volume::open(&mut dev).unwrap();
    volume.begin(&mut dev).unwrap();
    let data = vec![0xa5; volume.free_blocks() as usize * BLOCK_SIZE];
    let inode = volume
        .create(&mut dev, meta(S_IFREG, data.len(), 1), &data)
        .unwrap();
    assert_eq!(volume.free_blocks(), 0);
    let writes = dev.writes.len();
    assert_eq!(
        volume.create(&mut dev, meta(S_IFREG, 1, 1), b"x"),
        Err(ENOSPC)
    );
    assert_eq!(dev.writes.len(), writes);
    let data = &data[..data.len() - BLOCK_SIZE];
    volume
        .replace(&mut dev, inode, meta(S_IFREG, data.len(), 1), data)
        .unwrap();
    assert_eq!(volume.free_blocks(), 1);
    assert_eq!(
        volume.create(&mut dev, meta(S_IFREG, 1, 1), b"x"),
        Ok(inode + 1)
    );
    let mut tail = [0; 4];
    assert_eq!(
        volume.read(&mut dev, inode, data.len() as u64 - 2, &mut tail),
        Ok(2)
    );
    assert_eq!(tail, [0xa5, 0xa5, 0, 0]);
}

#[cfg(feature = "server-root")]
#[test]
fn validation_batches_only_occupied_inode_table_pages_and_checks_later_inodes() {
    let mut dev = image(512);
    let mut volume = Volume::open(&mut dev).unwrap();
    volume.begin(&mut dev).unwrap();
    for page in [1].into_iter().chain(3..=20) {
        let ino = page * INODES_PER_BLOCK + 1;
        volume
            .create_at(&mut dev, ino, meta(S_IFREG, 1, 1), b"x")
            .unwrap();
    }
    volume.finish(&mut dev).unwrap();
    dev.read_runs.clear();
    assert!(Volume::open(&mut dev).is_ok());
    let start = volume.groups.inode_block(1).unwrap();
    assert_eq!(
        dev.read_runs,
        [(start, 2), (start + 3, 16), (start + 19, 2)]
    );

    let (block, offset) = volume.inode_address(INODES_PER_BLOCK + 1).unwrap();
    dev.block(block)[offset + 0x28] ^= 1;
    assert!(matches!(Volume::open(&mut dev), Err(EIO)));
}

#[cfg(feature = "server-root")]
#[test]
fn regular_reads_batch_full_blocks_between_sparse_and_partial_blocks() {
    let mut dev = image(256);
    let mut volume = Volume::open(&mut dev).unwrap();
    dev.read_runs.clear();
    volume.begin(&mut dev).unwrap();
    let mut data = vec![0x5b; 37 * BLOCK_SIZE + 13];
    data[33 * BLOCK_SIZE..35 * BLOCK_SIZE].fill(0);
    data[35 * BLOCK_SIZE..].fill(0xd5);
    let ino = volume
        .create(&mut dev, meta(S_IFREG, data.len(), 1), &data)
        .unwrap();
    let inode = volume.inode(&mut dev, ino).unwrap();
    let map = volume
        .map(&mut dev, ino, &inode, inode.metadata().unwrap())
        .unwrap();
    let (head, false) = map.physical(0).unwrap() else {
        panic!()
    };
    let (tail, false) = map.physical(35).unwrap() else {
        panic!()
    };
    assert_eq!(dev.read_runs, []);

    let offset = 23;
    let mut out = vec![0xff; data.len()];
    assert_eq!(
        volume.read(&mut dev, ino, offset as u64, &mut out),
        Ok(data.len() - offset)
    );
    assert_eq!(&out[..data.len() - offset], &data[offset..]);
    assert_eq!(&out[data.len() - offset..], &[0xff; 23]);
    assert_eq!(dev.read_runs, [(head + 1, 32), (tail, 2)]);
}

/// Run e2fsck -fn and debugfs against the resulting disposable image.
#[test]
#[ignore = "requires KERUBA_EXT4_TEST_SOURCE and a fresh KERUBA_EXT4_TEST_OUTPUT path"]
fn e2fsprogs_image_round_trip() {
    let source = env::var_os("KERUBA_EXT4_TEST_SOURCE").unwrap();
    let output = env::var_os("KERUBA_EXT4_TEST_OUTPUT").unwrap();
    let mut dev = Disk::new(fs::read(source).unwrap());
    let mut volume = Volume::open(&mut dev).unwrap();
    let root = volume.stat(&mut dev, ROOT_INO).unwrap();
    let mut dir = vec![0; root.size as usize];
    assert_eq!(volume.read(&mut dev, ROOT_INO, 0, &mut dir), Ok(dir.len()));
    volume.begin(&mut dev).unwrap();
    let child = volume
        .create(
            &mut dev,
            meta(S_IFDIR | 0o700, BLOCK_SIZE, 2),
            &[0; BLOCK_SIZE],
        )
        .unwrap();
    append_entry(&mut dir, child, b"keruba-host-test", 2);
    volume
        .replace(
            &mut dev,
            ROOT_INO,
            Metadata {
                links: root.links + 1,
                ..root
            },
            &dir,
        )
        .unwrap();
    let mut dir = [0; BLOCK_SIZE];
    blank_dir(&mut dir, child, ROOT_INO);
    let mut payload = vec![0; 32 * BLOCK_SIZE + 9];
    for block in (0..32).step_by(2) {
        payload[block * BLOCK_SIZE] = b'a' + block as u8 % 26;
    }
    let mut regular = meta(S_IFREG | 0o640, payload.len(), 2);
    regular.uid = 123_456;
    regular.gid = 456_789;
    let file = volume.create(&mut dev, regular, &payload).unwrap();
    let reused = volume
        .create(&mut dev, meta(S_IFREG | 0o600, 4, 1), b"gone")
        .unwrap();
    volume.remove(&mut dev, reused).unwrap();
    let short = volume
        .create(&mut dev, meta(S_IFLNK | 0o777, 4, 1), b"file")
        .unwrap();
    assert_eq!(short, reused);
    let long_payload = [b'x'; 60];
    let long = volume
        .create(
            &mut dev,
            meta(S_IFLNK | 0o777, long_payload.len(), 1),
            &long_payload,
        )
        .unwrap();
    for (ino, name, kind) in [
        (file, b"file".as_slice(), 1),
        (file, b"hardlink", 1),
        (short, b"short", 7),
        (long, b"long", 7),
    ] {
        append_entry(&mut dir, ino, name, kind);
    }
    volume
        .replace(&mut dev, child, meta(S_IFDIR | 0o700, BLOCK_SIZE, 2), &dir)
        .unwrap();
    volume.finish(&mut dev).unwrap();
    let reopened = Volume::open(&mut dev).unwrap();
    assert_eq!(reopened.stat(&mut dev, file).unwrap(), regular);
    let mut read = vec![0xff; payload.len()];
    assert_eq!(reopened.read(&mut dev, file, 0, &mut read), Ok(read.len()));
    assert_eq!(read, payload);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .unwrap()
        .write_all(&dev.bytes)
        .unwrap();
}

#[cfg(keruba_dynamic_disk)]
pub(crate) mod wide_namespace {
    use super::*;
    use checksum::DIR_DATA_LEN;
    use std::collections::BTreeMap;

    pub(crate) const FILES: u32 = 66_000;
    const GROUPS: u32 = 3;
    const GROUP_BLOCKS: u32 = 8192;
    const GROUP_INODES: u32 = 24_576;
    const BLOCKS: u32 = GROUPS * GROUP_BLOCKS;
    const INODES: u32 = GROUPS * GROUP_INODES;
    const USED_INODES: u32 = FIRST_INO - 1 + FILES;
    const ROOT_DATA: u32 = 4 + GROUP_INODES / INODES_PER_BLOCK;

    pub(crate) struct WideDisk {
        contents: BTreeMap<u32, Box<Block>>,
        blocks: u32,
        pub(crate) writes: usize,
    }

    impl WideDisk {
        pub(in crate::ext4) fn block_mut(&mut self, block: u32) -> &mut Block {
            assert!(block < self.blocks);
            self.contents
                .entry(block)
                .or_insert_with(|| Box::new([0; BLOCK_SIZE]))
        }
    }

    impl Device for WideDisk {
        fn blocks(&self) -> u64 {
            u64::from(self.blocks)
        }

        fn read(&mut self, block: u32, dst: &mut Block) -> Result<(), i32> {
            if block >= self.blocks {
                return Err(EIO);
            }
            if let Some(data) = self.contents.get(&block) {
                dst.copy_from_slice(data.as_ref());
            } else {
                dst.fill(0);
            }
            Ok(())
        }

        fn write(&mut self, block: u32, src: &Block) -> Result<(), i32> {
            self.block_mut(block).copy_from_slice(src);
            self.writes += 1;
            Ok(())
        }

        fn flush(&mut self) -> Result<(), i32> {
            Ok(())
        }
    }

    pub(crate) fn image() -> WideDisk {
        let mut disk = WideDisk {
            contents: BTreeMap::new(),
            blocks: BLOCKS,
            writes: 0,
        };
        // Each six-byte file name occupies a 16-byte record.
        let per_block = (DIR_DATA_LEN / 16) as u32;
        let first = ((DIR_DATA_LEN - 24) / 16) as u32;
        let dir_blocks = 1 + (FILES - first).div_ceil(per_block);
        let used_blocks = GROUPS * (2 + GROUP_INODES / INODES_PER_BLOCK) + 4 + dir_blocks;
        let mut superblock = [0; SUPER];
        let sb = &mut superblock[..];
        for (offset, value) in [
            (0, INODES),
            (4, BLOCKS),
            (0xc, BLOCKS - used_blocks),
            (0x10, INODES - USED_INODES),
            (0x18, 2),
            (0x1c, 2),
            (0x20, GROUP_BLOCKS),
            (0x24, GROUP_BLOCKS),
            (0x28, GROUP_INODES),
            (0x30, 1_700_000_000),
            (0x4c, 1),
            (0x54, FIRST_INO),
            (0x5c, 0x28),
            (0x60, 0x2c2),
            (0x64, 0x46b),
        ] {
            put32(sb, offset, value);
        }
        for (offset, value) in [
            (0x38, 0xef53),
            (0x3a, 1),
            (0x58, INODE_SIZE as u16),
            (0xfe, 64),
            (0x15c, 32),
            (0x15e, 32),
        ] {
            put16(sb, offset, value);
        }
        sb[0x175] = 1;
        assert!(Checksums::seal_super(sb));
        let checksums = Checksums::from_super(sb).unwrap();
        disk.block_mut(0)[SUPER..2 * SUPER].copy_from_slice(sb);

        let mut descriptors = [0; BLOCK_SIZE];
        for group in 0..GROUPS {
            let base = group * GROUP_BLOCKS;
            let mut blocks = [0xff; BLOCK_SIZE];
            blocks[..GROUP_BLOCKS as usize / 8].fill(0);
            let had_super = group < 2;
            let metadata_end =
                4 + GROUP_INODES / INODES_PER_BLOCK + if group == 0 { dir_blocks } else { 0 };
            let metadata_start = if had_super { 0 } else { 2 };
            for bit in metadata_start..metadata_end {
                set_bit(&mut blocks, bit, true);
            }
            disk.block_mut(base + 2).copy_from_slice(&blocks);
            let used = USED_INODES
                .saturating_sub(group * GROUP_INODES)
                .min(GROUP_INODES);
            let mut inodes = [0xff; BLOCK_SIZE];
            for bit in used..GROUP_INODES {
                set_bit(&mut inodes, bit, false);
            }
            disk.block_mut(base + 3).copy_from_slice(&inodes);

            let at = group as usize * 64;
            let desc = &mut descriptors[at..at + 64];
            put32(desc, 0, base + 2);
            put32(desc, 4, base + 3);
            put32(desc, 8, base + 4);
            put16(
                desc,
                12,
                (GROUP_BLOCKS - (metadata_end - metadata_start)) as u16,
            );
            put16(desc, 14, (GROUP_INODES - used) as u16);
            put16(desc, 16, u16::from(group == 0));
            put16(desc, 18, 4);
            assert!(checksums.seal_block_bitmap(desc, &blocks));
            assert!(checksums.seal_inode_bitmap(desc, &inodes));
            assert!(checksums.seal_group(group, desc));
        }
        disk.block_mut(1).copy_from_slice(&descriptors);
        let mut backup = superblock;
        put16(&mut backup, 0x5a, 1);
        assert!(Checksums::seal_super(&mut backup));
        disk.block_mut(GROUP_BLOCKS)[..SUPER].copy_from_slice(&backup);
        disk.block_mut(GROUP_BLOCKS + 1)
            .copy_from_slice(&descriptors);

        let mut file = Inode::new(meta(S_IFREG, 0, 1).ctime, 32, 1).unwrap();
        file.set_metadata(meta(S_IFREG | 0o644, 0, 1)).unwrap();
        file.set_extent_payload(&Map::new());
        let mut root = Inode::new(meta(S_IFDIR, 0, 2).ctime, 32, 1).unwrap();
        root.set_metadata(meta(S_IFDIR | 0o755, dir_blocks as usize * BLOCK_SIZE, 2))
            .unwrap();
        let mut map = Map::new();
        for block in 0..dir_blocks {
            map.add_block(block, ROOT_DATA + block).unwrap();
        }
        root.set_extent_payload(&map);

        for ino in 1..=USED_INODES {
            let offset = (ino - 1) % GROUP_INODES;
            let group = (ino - 1) / GROUP_INODES;
            let block = group * GROUP_BLOCKS + 4 + offset / INODES_PER_BLOCK;
            let at = (offset % INODES_PER_BLOCK) as usize * INODE_SIZE;
            let slot = &mut disk.block_mut(block)[at..at + INODE_SIZE];
            if ino == ROOT_INO {
                slot.copy_from_slice(root.bytes());
            } else if ino >= FIRST_INO {
                slot.copy_from_slice(file.bytes());
            }
            assert!(checksums.seal_inode(ino, slot));
        }

        let mut file = 0;
        for index in 0..dir_blocks {
            let block = disk.block_mut(ROOT_DATA + index);
            let mut at = 0;
            if index == 0 {
                dir_entry(&mut block[..12], ROOT_INO, b".", 2);
                dir_entry(&mut block[12..24], ROOT_INO, b"..", 2);
                at = 24;
            }
            let count = (FILES - file).min(if index == 0 { first } else { per_block });
            for i in 0..count {
                let end = if i + 1 == count {
                    DIR_DATA_LEN
                } else {
                    at + 16
                };
                let name = format!("f{file:05}");
                dir_entry(&mut block[at..end], FIRST_INO + file, name.as_bytes(), 1);
                file += 1;
                at = end;
            }
            assert!(checksums.inode_seed(ROOT_INO, 1).seal_dir(block));
        }
        assert_eq!(file, FILES);
        disk
    }
    /// The sparse host backing stores only the metadata blocks and the
    /// inode table pages that are actually occupied. The device addresses
    /// the advertised volume without reserving unused media.
    pub(in crate::ext4) fn groups_image(count: u32, final_blocks: u32) -> WideDisk {
        let blocks = (count - 1) * BITMAP_BITS + final_blocks;
        let inodes = count * BITMAP_BITS;
        const TABLE_BLOCKS: u32 = BITMAP_BITS / INODES_PER_BLOCK;
        let descriptor_blocks = count.div_ceil(64);
        let first_reserved = 1 + descriptor_blocks;
        let block_map = first_reserved + 1;
        let inode_map = block_map + 1;
        let table = inode_map + 1;
        let root_data = table + TABLE_BLOCKS;
        let resize_dind = root_data + 1;
        let backups: Vec<_> = [1, 3, 5, 7, 9, 25, 27, 49, 81, 125, 243, 343, 625, 729]
            .into_iter()
            .filter(|&group| group < count)
            .collect();
        let mut disk = WideDisk {
            contents: BTreeMap::new(),
            blocks,
            writes: 0,
        };
        let mut superblock = [0; SUPER];
        let used_blocks =
            count * (2 + TABLE_BLOCKS) + (descriptor_blocks + 2) * (1 + backups.len() as u32) + 2;
        for (offset, value) in [
            (0, inodes),
            (4, blocks),
            (0xc, blocks - used_blocks),
            (0x10, inodes - 11),
            (0x18, 2),
            (0x1c, 2),
            (0x20, BITMAP_BITS),
            (0x24, BITMAP_BITS),
            (0x28, BITMAP_BITS),
            (0x30, 1_700_000_000),
            (0x4c, 1),
            (0x54, FIRST_INO),
            (0x5c, 0x38),
            (0x60, 0x2c2),
            (0x64, 0x46b),
        ] {
            put32(&mut superblock, offset, value);
        }
        for (offset, value) in [
            (0x38, 0xef53),
            (0x3a, 1),
            (0x58, INODE_SIZE as u16),
            (0xce, 1),
            (0xfe, 64),
            (0x15c, 32),
            (0x15e, 32),
        ] {
            put16(&mut superblock, offset, value);
        }
        superblock[0x175] = 1;
        assert!(Checksums::seal_super(&mut superblock));
        let checksums = Checksums::from_super(&superblock).unwrap();
        disk.block_mut(0)[SUPER..2 * SUPER].copy_from_slice(&superblock);

        let mut descriptors = vec![[0; BLOCK_SIZE]; descriptor_blocks as usize];
        for group in 0..count {
            let base = group * BITMAP_BITS;
            let mut blocks = [0; BLOCK_SIZE];
            let first = if group == 0 || backups.contains(&group) {
                0
            } else {
                block_map
            };
            let end = root_data + 2 * u32::from(group == 0);
            let width = if group == count - 1 {
                final_blocks
            } else {
                BITMAP_BITS
            };
            for bit in (first..end).chain(width..BITMAP_BITS) {
                set_bit(&mut blocks, bit, true);
            }
            let mut inodes = [0; BLOCK_SIZE];
            let used = if group == 0 {
                for bit in 0..FIRST_INO - 1 {
                    set_bit(&mut inodes, bit, true);
                }
                FIRST_INO - 1
            } else if group == count - 1 {
                set_bit(&mut inodes, BITMAP_BITS - 1, true);
                1
            } else {
                0
            };
            // Linux can leave both on-disk maps uninitialized in an empty
            // sparse-super group, including its reserved descriptor block.
            let lazy = matches!(group, 49 | 343 | 729) && group != count - 1;
            if !lazy {
                disk.block_mut(base + block_map).copy_from_slice(&blocks);
                disk.block_mut(base + inode_map).copy_from_slice(&inodes);
            }
            let desc =
                &mut descriptors[group as usize / 64].as_chunks_mut::<64>().0[group as usize % 64];
            put32(desc, 0, base + block_map);
            put32(desc, 4, base + inode_map);
            put32(desc, 8, base + table);
            put16(desc, 12, (width - (end - first)) as u16);
            put16(desc, 14, (BITMAP_BITS - used) as u16);
            put16(desc, 16, u16::from(group == 0));
            put16(desc, 18, if lazy { 7 } else { 4 });
            if !lazy {
                assert!(checksums.seal_block_bitmap(desc, &blocks));
                assert!(checksums.seal_inode_bitmap(desc, &inodes));
            }
            assert!(checksums.seal_group(group, desc));
        }
        for (index, block) in descriptors.iter().enumerate() {
            disk.block_mut(1 + index as u32).copy_from_slice(block);
        }
        put32(
            disk.block_mut(resize_dind),
            descriptor_blocks as usize * 4,
            first_reserved,
        );
        for (slot, group) in backups.iter().copied().enumerate() {
            put32(
                disk.block_mut(first_reserved),
                slot * 4,
                group * BITMAP_BITS + first_reserved,
            );
            let mut backup = superblock;
            put16(&mut backup, 0x5a, group as u16);
            assert!(Checksums::seal_super(&mut backup));
            disk.block_mut(group * BITMAP_BITS)[..SUPER].copy_from_slice(&backup);
            for (index, block) in descriptors.iter().enumerate() {
                disk.block_mut(group * BITMAP_BITS + 1 + index as u32)
                    .copy_from_slice(block);
            }
        }

        let mut root = Inode::new(meta(S_IFDIR, 0, 2).ctime, 32, 1).unwrap();
        root.set_metadata(meta(S_IFDIR | 0o755, BLOCK_SIZE, 2))
            .unwrap();
        let mut map = Map::new();
        map.add_block(0, root_data).unwrap();
        root.set_extent_payload(&map);
        for ino in 1..FIRST_INO {
            let start = (ino - 1) as usize * INODE_SIZE;
            let slot = &mut disk.block_mut(table)[start..start + INODE_SIZE];
            if ino == ROOT_INO {
                slot.copy_from_slice(root.bytes());
            } else if ino == resize::INO {
                let size = (1024_u64 * 1024 + 1024 + 12) * BLOCK_SIZE as u64;
                put16(slot, 0, S_IFREG | 0o600);
                put16(slot, 0x1a, 1);
                put16(slot, 0x80, 32);
                put32(slot, 0x4, size as u32);
                put32(slot, 0x1c, 8 * (2 + backups.len() as u32));
                put32(slot, 0x6c, (size >> 32) as u32);
                put32(slot, 0x28 + 13 * 4, resize_dind);
            }
            assert!(checksums.seal_inode(ino, slot));
        }
        let mut last = Inode::new(meta(S_IFREG, 0, 1).ctime, 32, 2).unwrap();
        last.set_metadata(meta(S_IFREG | 0o600, 0, 1)).unwrap();
        last.set_extent_payload(&Map::new());
        let slot = &mut disk.block_mut((count - 1) * BITMAP_BITS + root_data - 1)
            [BLOCK_SIZE - INODE_SIZE..];
        slot.copy_from_slice(last.bytes());
        assert!(checksums.seal_inode(inodes, slot));

        let dir = disk.block_mut(root_data);
        dir_entry(&mut dir[..12], ROOT_INO, b".", 2);
        dir_entry(&mut dir[12..24], ROOT_INO, b"..", 2);
        dir_entry(&mut dir[24..DIR_DATA_LEN], inodes, b"last", 1);
        assert!(checksums.inode_seed(ROOT_INO, 1).seal_dir(dir));
        disk
    }

    #[test]
    fn opens_and_writes_the_last_inode_of_sixty_four_full_groups() {
        let mut disk = groups_image(64, BITMAP_BITS);
        let mut volume = Volume::open(&mut disk).unwrap();
        let last = 64 * BITMAP_BITS;
        assert_eq!(volume.inodes(), last);
        assert_eq!(volume.free_inodes(), last - 11);
        assert!(volume.inode_allocated(ROOT_INO));
        assert!(!volume.inode_allocated(131_072));
        assert!(volume.inode_allocated(last));
        for ino in [0, last + 1, u32::MAX] {
            assert_eq!(volume.inode_address(ino), Err(ENOENT));
            assert!(!volume.inode_allocated(ino));
        }
        assert_eq!(volume.inode_address(131_073), Ok((4 * BITMAP_BITS + 5, 0)));
        assert_eq!(
            volume.inode_address(16 * BITMAP_BITS + 1),
            Ok((16 * BITMAP_BITS + 5, 0))
        );
        for group in [1, 3, 5, 7, 9, 25, 27, 49] {
            assert!(!volume.is_data_block(group * BITMAP_BITS));
            assert!(!volume.is_data_block(group * BITMAP_BITS + 1));
            assert!(bit_set(&volume.block_bitmap, group * BITMAP_BITS + 2));
        }
        for group in [2, 16, 24, 26, 28, 48, 50, 63] {
            assert!(volume.is_data_block(group * BITMAP_BITS));
        }
        assert_eq!(
            volume.inode_address(last),
            Ok((
                63 * BITMAP_BITS + 4 + BITMAP_BITS / INODES_PER_BLOCK,
                BLOCK_SIZE - INODE_SIZE
            ))
        );
        assert_eq!(volume.stat(&mut disk, last).unwrap().mode, S_IFREG | 0o600);
        volume.begin(&mut disk).unwrap();
        volume
            .replace(&mut disk, last, meta(S_IFREG | 0o600, 4, 1), b"last")
            .unwrap();
        volume.finish(&mut disk).unwrap();
        let lazy_start = 49 * BITMAP_BITS;
        assert!(!disk.contents.contains_key(&(lazy_start + 3)));
        assert!(!disk.contents.contains_key(&(lazy_start + 4)));
        let reopened = Volume::open(&mut disk).unwrap();
        let mut bytes = [0; 4];
        assert_eq!(reopened.read(&mut disk, last, 0, &mut bytes), Ok(4));
        assert_eq!(&bytes, b"last");
        assert_eq!(&disk.contents[&(63 * BITMAP_BITS)][..4], b"last");
    }

    #[test]
    fn rejects_a_checksummed_inode_total_inconsistent_with_full_groups() {
        let mut disk = groups_image(64, BITMAP_BITS);
        let sb = &mut disk.block_mut(0)[SUPER..2 * SUPER];
        let inodes = 64 * BITMAP_BITS - INODES_PER_BLOCK;
        put32(sb, 0, inodes);
        put32(sb, 0x10, inodes - 11);
        assert!(Checksums::seal_super(sb));
        assert_eq!(Volume::open(&mut disk).err(), Some(EIO));
    }

    #[test]
    fn persists_only_the_changed_map_in_a_lazy_group() {
        let mut disk = groups_image(64, BITMAP_BITS);
        let mut volume = Volume::open(&mut disk).unwrap();
        let base = 49 * BITMAP_BITS;
        let ino = base + 1;
        volume.begin(&mut disk).unwrap();
        disk.writes = 0;
        volume
            .create_at(&mut disk, ino, meta(S_IFREG | 0o600, 0, 1), b"")
            .unwrap();
        volume.sync(&mut disk).unwrap();
        // Inode slot, inode bitmap, primary descriptor table and superblock.
        assert_eq!(disk.writes, 4);
        assert!(disk.contents.contains_key(&(base + 4)));
        assert!(!disk.contents.contains_key(&(base + 3)));
        assert_eq!(get16(&disk.contents[&1][49 * 64..], 18), 6);
        volume.remove(&mut disk, ino).unwrap();
        volume.finish(&mut disk).unwrap();
        assert!(!Volume::open(&mut disk).unwrap().inode_allocated(ino));
    }

    #[test]
    fn refuses_a_resize_pointer_into_the_wrong_sparse_super_group() {
        let mut disk = groups_image(64, BITMAP_BITS);
        put32(disk.block_mut(2), 7 * 4, 48 * BITMAP_BITS + 2);
        assert_eq!(Volume::open(&mut disk).err(), Some(EIO));
    }

    #[test]
    fn admits_a_partial_sixty_fourth_group_and_rejects_unallocated_padding() {
        let mut disk = groups_image(64, 4097);
        let volume = Volume::open(&mut disk).unwrap();
        let end = 63 * BITMAP_BITS + 4097;
        assert_eq!(volume.blocks, end);
        assert_eq!(volume.inodes(), 64 * BITMAP_BITS);
        assert!(!volume.is_data_block(end));
        assert!(volume.is_data_block(end - 1));
        assert!(bit_set(&volume.block_bitmap, end));
        assert_eq!(volume.free_blocks(), end - 64 * 2050 - 27 - 2);

        let primary = disk.contents[&0].clone();
        let checksums = Checksums::from_super(&primary[SUPER..2 * SUPER]).unwrap();
        let mut bitmap = [0; BLOCK_SIZE];
        disk.read(63 * BITMAP_BITS + 3, &mut bitmap).unwrap();
        set_bit(&mut bitmap, 4097, false);
        disk.write(63 * BITMAP_BITS + 3, &bitmap).unwrap();
        let desc = &mut disk.block_mut(1).as_chunks_mut::<64>().0[63];
        assert!(checksums.seal_block_bitmap(desc, &bitmap));
        assert!(checksums.seal_group(63, desc));
        assert_eq!(Volume::open(&mut disk).err(), Some(EIO));
    }
    #[test]
    fn writes_the_last_inode_on_a_partial_group_sixty_four_gibibyte_volume() {
        let mut disk = groups_image(512, BITMAP_BITS - 7);
        let mut volume = Volume::open(&mut disk).unwrap();
        let last = 512 * BITMAP_BITS;
        assert_eq!(volume.blocks(), last - 7);
        assert_eq!(volume.inodes(), last);
        assert_eq!(volume.inode_address(last + 1), Err(ENOENT));
        assert_eq!(
            volume.inode_address(last),
            Ok((511 * BITMAP_BITS + 2059, 3840))
        );
        assert_eq!(
            volume.inode_address(64 * BITMAP_BITS + 1),
            Ok((64 * BITMAP_BITS + 12, 0))
        );
        assert_eq!(volume.groups.descriptor_blocks(), 8);
        assert!(!volume.is_data_block(8));
        for group in [81, 125, 243, 343] {
            let base = group * BITMAP_BITS;
            assert!(!volume.is_data_block(base + 8));
            assert!(bit_set(&volume.block_bitmap, base + 9));
            assert_eq!(disk.contents[&(base + 8)][..], disk.contents[&8][..]);
        }
        let original_first = disk.contents[&1].clone();
        let original_last = disk.contents[&8].clone();
        volume.begin(&mut disk).unwrap();
        volume
            .replace(&mut disk, last, meta(S_IFREG | 0o600, 4, 1), b"last")
            .unwrap();
        volume.finish(&mut disk).unwrap();
        assert_eq!(disk.contents[&1], original_first);
        assert_ne!(disk.contents[&8], original_last);
        assert_eq!(&disk.contents[&(511 * BITMAP_BITS)][..4], b"last");
        let reopened = Volume::open(&mut disk).unwrap();
        let mut bytes = [0; 4];
        assert_eq!(reopened.read(&mut disk, last, 0, &mut bytes), Ok(4));
        assert_eq!(&bytes, b"last");
    }

    #[test]
    fn rejects_a_bad_last_descriptor_block_and_padded_bitmap_high_bits() {
        let mut disk = groups_image(65, 4097);
        let primary = disk.contents[&0].clone();
        let checksums = Checksums::from_super(&primary[SUPER..2 * SUPER]).unwrap();
        disk.block_mut(2)[30] ^= 1;
        assert_eq!(Volume::open(&mut disk).err(), Some(EIO));
        disk.block_mut(2)[30] ^= 1;
        assert!(Volume::open(&mut disk).is_ok());

        let mut bitmap = [0; BLOCK_SIZE];
        let home = 64 * BITMAP_BITS + 4;
        disk.read(home, &mut bitmap).unwrap();
        set_bit(&mut bitmap, 4097, false);
        disk.write(home, &bitmap).unwrap();
        let desc = &mut disk.block_mut(2).as_chunks_mut::<64>().0[0];
        assert!(checksums.seal_block_bitmap(desc, &bitmap));
        assert!(checksums.seal_group(64, desc));
        assert_eq!(Volume::open(&mut disk).err(), Some(EIO));
    }
    #[test]
    fn persists_a_high_inode_after_the_former_group_limit() {
        let mut disk = groups_image(731, 4097);
        let mut volume = Volume::open(&mut disk).unwrap();
        let last = 731 * BITMAP_BITS;
        let last_group = 730 * BITMAP_BITS;
        assert_eq!(volume.inodes(), last);
        assert_eq!(volume.blocks(), last_group + 4097);
        assert_eq!(volume.groups.count(), 731);
        assert_eq!(volume.groups.descriptor_blocks(), 12);
        assert_eq!(volume.inode_address(last), Ok((last_group + 2063, 3840)));
        assert_eq!(volume.inode_address(last + 1), Err(ENOENT));
        let backups = volume.groups.backup_starts();
        assert_eq!(
            backups[backups.len() - 2..],
            [625 * BITMAP_BITS, 729 * BITMAP_BITS]
        );
        for &backup in &backups[backups.len() - 2..] {
            assert!(!volume.is_data_block(backup + 12));
            assert!(bit_set(&volume.block_bitmap, backup + 13));
        }
        let first = disk.contents[&1].clone();
        let final_gdt = disk.contents[&12].clone();
        volume.begin(&mut disk).unwrap();
        volume
            .replace(&mut disk, last, meta(S_IFREG | 0o600, 4, 1), b"high")
            .unwrap();
        volume.finish(&mut disk).unwrap();
        assert_eq!(disk.contents[&1], first);
        assert_ne!(disk.contents[&12], final_gdt);
        let reopened = Volume::open(&mut disk).unwrap();
        let mut block = [0; 4];
        assert_eq!(reopened.read(&mut disk, last, 0, &mut block), Ok(4));
        assert_eq!(&block, b"high");
    }

    #[test]
    fn refuses_a_contiguous_descriptor_table_that_cannot_fit_in_group_zero() {
        let mut disk = groups_image(64, BITMAP_BITS);
        // There are 16,384 groups at this width, requiring 256 descriptor
        // blocks. The superblock needs an additional block in group zero.
        disk.blocks = 16_384 * 256;
        let sb = &mut disk.block_mut(0)[SUPER..2 * SUPER];
        put32(sb, 4, 16_384 * 256);
        put32(sb, 0x20, 256);
        put32(sb, 0x24, 256);
        put32(sb, 0x28, 16);
        put32(sb, 0, 16_384 * 16);
        put32(sb, 0x10, 16_384 * 16 - 11);
        put32(sb, 0x0c, 0);
        assert!(Checksums::seal_super(sb));
        assert_eq!(Volume::open(&mut disk).err(), Some(EIO));
    }
}
