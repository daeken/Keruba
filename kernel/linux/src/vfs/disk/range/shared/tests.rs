use super::*;
use crate::ext4::tests::image;
use std::vec;

const OPEN: OpenOptions = OpenOptions {
    read: true,
    write: true,
    create: true,
    exclusive: false,
    truncate: false,
    directory: false,
    nofollow: false,
    path_only: false,
    require_owner: false,
    mode: 0o600,
    umask: 0,
};

#[test]
fn clean_resident_mapping_stages_requested_pages_without_syncing_other_files() {
    let mut dev = image(256);
    #[cfg(not(keruba_dynamic_disk))]
    let mut ram = vec![0; 8 * BLOCK_SIZE];
    #[cfg(not(keruba_dynamic_disk))]
    let mut fs = Vfs::new(&mut ram);
    #[cfg(keruba_dynamic_disk)]
    let mut fs = Vfs::new_disk_heap(|| (1 << 24, 1 << 24));
    let mut staging = vec![[0; BLOCK_SIZE]; 64];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let node = fs.open(root, b"library", OPEN).unwrap();
    let mut data = vec![0x24; 2 * BLOCK_SIZE + 3];
    data[BLOCK_SIZE..2 * BLOCK_SIZE].fill(0x81);
    data[2 * BLOCK_SIZE..].copy_from_slice(b"end");
    fs.write(node, 0, &data, false).unwrap();
    fs.sync_ext4(&mut dev, &mut staging).unwrap();

    let dirty = fs.open(root, b"unrelated", OPEN).unwrap();
    fs.write(dirty, 0, b"pending", false).unwrap();
    let transfers = (dev.writes.len(), dev.flushes);
    staging[..3].fill([0xff; BLOCK_SIZE]);
    let range = BLOCK_SIZE..3 * BLOCK_SIZE;
    assert_eq!(
        fs.stage_shared_ext4(node, range.clone(), false, &mut dev, &mut staging),
        Ok(true)
    );
    assert!(fs.ext4_unloaded(node));
    assert_eq!(staging[0], [0x81; BLOCK_SIZE]);
    assert_eq!(&staging[1][..3], b"end");
    assert!(staging[1][3..].iter().all(|&byte| byte == 0));
    assert_eq!(staging[2], [0xff; BLOCK_SIZE]);
    assert_eq!((dev.writes.len(), dev.flushes), transfers);
    assert_eq!(
        fs.stage_shared_ext4(node, range, false, &mut dev, &mut staging),
        Ok(false)
    );
}

#[test]
fn stage_keeps_the_open_unlinked_file_and_publishes_dirty_data_before_releasing_it() {
    let mut dev = image(256);
    let mut ram = vec![0; 8 * BLOCK_SIZE];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 64];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let node = fs.open(root, b"orphan", OPEN).unwrap();
    fs.write(node, 0, b"dirty bytes", false).unwrap();
    fs.unlink(root, b"orphan", false).unwrap();
    assert_eq!(
        fs.stage_shared_ext4(node, 0..BLOCK_SIZE, false, &mut dev, &mut staging[..1]),
        Err(ENOSPC)
    );
    assert_eq!(fs.regular(node).unwrap(), b"dirty bytes");
    assert_eq!(
        fs.stage_shared_ext4(node, 0..BLOCK_SIZE, false, &mut dev, &mut staging),
        Ok(true)
    );
    assert_eq!(&staging[0][..11], b"dirty bytes");
    assert!(staging[0][11..].iter().all(|&byte| byte == 0));
    assert_eq!(fs.stat(node).unwrap().nlink, 0);

    let mut read = [0; 11];
    assert_eq!(fs.read_ext4_range(node, &mut dev, 0, &mut read), Ok(11));
    assert_eq!(&read, b"dirty bytes");
}

#[test]
fn header_mapping_survives_live_growth_and_persists_all_changed_pages() {
    let mut dev = image(256);
    let mut ram = vec![0; 8 * BLOCK_SIZE];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 64];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let node = fs.open(root, b"journal", OPEN).unwrap();
    fs.write(node, 0, b"header", false).unwrap();
    let original = fs.stat(node).unwrap();
    assert_eq!(fs.regular(node).unwrap(), b"header");

    assert_eq!(
        fs.stage_shared_ext4(node, 0..BLOCK_SIZE, true, &mut dev, &mut staging),
        Ok(true)
    );
    assert_eq!(&staging[0][..6], b"header");
    fs.pin_shared(node, 1).unwrap();
    assert!(fs.ext4_unloaded(node));
    assert_eq!(fs.stat(node).unwrap(), original);
    assert!(!fs.ext4_fits(node, None));
    assert_eq!(fs.cache_ext4_file(node, &mut dev), Err(26));

    let eof = BLOCK_SIZE + 8;
    let far = 6 * BLOCK_SIZE;
    fs.fallocate_ext4(node, 0, 6, (eof - 6) as i64, &mut dev, &mut staging)
        .unwrap();
    fs.fallocate_ext4(
        node,
        1,
        far as i64,
        BLOCK_SIZE as i64,
        &mut dev,
        &mut staging,
    )
    .unwrap();
    assert_eq!(
        fs.seek_ext4_range(node, &mut dev, BLOCK_SIZE as i64, true),
        Err(ENXIO)
    );
    let sectors = fs.blocks(node).unwrap();
    fs.prepare_shared_ext4(
        node,
        BLOCK_SIZE..2 * BLOCK_SIZE,
        true,
        &mut dev,
        &mut staging,
    )
    .unwrap();
    fs.pin_shared(node, 1).unwrap();
    assert_eq!(fs.blocks(node), Ok(sectors));
    let writes = dev.writes.len();
    fs.prepare_shared_ext4(node, 0..2 * BLOCK_SIZE, true, &mut dev, &mut staging)
        .unwrap();
    assert_eq!(dev.writes.len(), writes);
    assert_eq!(fs.stat(node).unwrap().size, eof as u64);
    assert_eq!(fs.truncate(node, 0), Err(EBUSY));
    assert_eq!(
        fs.truncate_ext4_range(node, 1, &mut dev, &mut staging),
        Err(EBUSY)
    );
    assert_eq!(
        fs.open(
            root,
            b"journal",
            OpenOptions {
                truncate: true,
                ..OPEN
            }
        ),
        Err(EBUSY)
    );
    assert_eq!(
        fs.fallocate_ext4(node, 3, 0, BLOCK_SIZE as i64, &mut dev, &mut staging),
        Err(EBUSY)
    );
    assert_eq!(
        fs.fallocate_ext4(node, 16, 0, BLOCK_SIZE as i64, &mut dev, &mut staging),
        Err(EBUSY)
    );

    fs.write_ext4_range(node, 9, b"written", &mut dev, &mut staging)
        .unwrap();
    let mut frames = [[0; BLOCK_SIZE]; 2];
    let mut pages = [(0, 0), (BLOCK_SIZE, 1)];
    for (off, slot) in pages {
        fs.read_ext4_range(node, &mut dev, off as u64, &mut frames[slot])
            .unwrap();
    }
    frames[0][..6].copy_from_slice(b"mapped");
    frames[1][..9].copy_from_slice(b"payload!!");
    let before = fs.stat(node).unwrap();
    let disk_before = dev.bytes.clone();
    fs.set_now(Timespec { sec: 123, nsec: 0 });
    assert_eq!(
        fs.writeback_shared_ext4(
            node,
            pages.into_iter(),
            |slot, page| *page = frames[slot],
            &mut dev,
            &mut staging[..1],
        ),
        Err(ENOSPC)
    );
    assert_eq!(fs.stat(node).unwrap(), before);
    assert!(dev.bytes == disk_before);
    fs.writeback_shared_ext4(
        node,
        pages.into_iter(),
        |slot, page| *page = frames[slot],
        &mut dev,
        &mut staging,
    )
    .unwrap();
    assert_eq!(fs.stat(node).unwrap().mtime.sec, 123);
    assert_eq!(fs.stat(node).unwrap().ctime.sec, 123);
    assert_eq!(fs.stat(node).unwrap().size, eof as u64);
    assert_eq!(fs.blocks(node), Ok(sectors));
    assert!(fs.ext4_unloaded(node));
    let mut data = [0; 16];
    assert_eq!(fs.read_ext4_range(node, &mut dev, 0, &mut data), Ok(16));
    assert_eq!(&data, b"mapped\0\0\0written");
    assert_eq!(
        fs.read_ext4_range(node, &mut dev, BLOCK_SIZE as u64, &mut data),
        Ok(8)
    );
    assert_eq!(&data[..8], b"payload!");

    pages.reverse();
    let writes = dev.writes.len();
    fs.set_now(Timespec { sec: 124, nsec: 0 });
    fs.writeback_shared_ext4(
        node,
        pages.into_iter(),
        |slot, page| *page = frames[slot],
        &mut dev,
        &mut staging,
    )
    .unwrap();
    assert_eq!(dev.writes.len(), writes);
    assert_eq!(fs.stat(node).unwrap().mtime.sec, 123);

    fs.truncate_ext4_range(node, (far + BLOCK_SIZE) as u64, &mut dev, &mut staging)
        .unwrap();
    assert_eq!(fs.blocks(node), Ok(sectors));
    assert_eq!(
        fs.seek_ext4_range(node, &mut dev, far as i64, false),
        Ok(far as u64)
    );
    assert_eq!(
        fs.read_ext4_range(node, &mut dev, eof as u64, &mut data),
        Ok(data.len())
    );
    assert_eq!(data, [0; 16]);
    fs.release(node).unwrap();
    assert_eq!(
        fs.remount_ext4(root, &mut dev, &mut staging, true, false),
        Err(EBUSY)
    );
    assert_eq!(fs.umount_ext4(root, &mut dev, &mut staging), Err(EBUSY));
    assert_eq!(fs.finish_ext4(&mut dev, &mut staging), Err(EBUSY));
    fs.unpin_shared(node);
    fs.unpin_shared(node);
    fs.umount_ext4(root, &mut dev, &mut staging).unwrap();
    assert_eq!(dev.fs_state(), 1);
    fs.mount_ext4_cached(root, &mut dev, true).unwrap();
    let node = fs.lookup(root, b"journal", true).unwrap();
    assert_eq!(fs.blocks(node), Ok(sectors));
    assert_eq!(fs.read_ext4_range(node, &mut dev, 0, &mut data), Ok(16));
    assert_eq!(&data, b"mapped\0\0\0written");
    assert_eq!(
        fs.read_ext4_range(node, &mut dev, BLOCK_SIZE as u64, &mut data),
        Ok(16)
    );
    assert_eq!(&data, b"payload!\0\0\0\0\0\0\0\0");
}

#[test]
fn mapped_inode_survives_last_link_and_last_open_description() {
    let mut dev = image(256);
    let mut ram = vec![0; BLOCK_SIZE];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 64];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let node = fs.open(root, b"orphan", OPEN).unwrap();
    fs.write(node, 0, b"before", false).unwrap();
    fs.prepare_shared_ext4(node, 0..BLOCK_SIZE, true, &mut dev, &mut staging)
        .unwrap();
    fs.pin_shared(node, 1).unwrap();
    fs.unlink(root, b"orphan", false).unwrap();
    fs.release(node).unwrap();
    assert_eq!(fs.stat(node).unwrap().nlink, 0);
    fs.writeback_shared_ext4(
        node,
        [(0, 0)].into_iter(),
        |_, page| page[..6].copy_from_slice(b"mapped"),
        &mut dev,
        &mut staging,
    )
    .unwrap();
    let mut data = [0; 6];
    assert_eq!(fs.read_ext4_range(node, &mut dev, 0, &mut data), Ok(6));
    assert_eq!(&data, b"mapped");
    let ino = fs.stat(node).unwrap().ino as u32;
    assert_eq!(&dev.bytes[1256..1260], &ino.to_le_bytes());
    fs.unpin_shared(node);
    fs.finish_ext4(&mut dev, &mut staging).unwrap();
    assert_eq!(&dev.bytes[1256..1260], &[0; 4]);
    assert_eq!(dev.fs_state(), 1);
}

#[test]
fn writable_admission_materializes_only_the_requested_holes_and_reservations() {
    let mut dev = image(256);
    let mut ram = vec![0; BLOCK_SIZE];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 64];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let node = fs.open(root, b"sparse", OPEN).unwrap();
    fs.truncate_ext4_range(node, (4 * BLOCK_SIZE + 1) as u64, &mut dev, &mut staging)
        .unwrap();
    fs.fallocate_ext4(
        node,
        1,
        (2 * BLOCK_SIZE) as i64,
        (3 * BLOCK_SIZE) as i64,
        &mut dev,
        &mut staging,
    )
    .unwrap();
    let sectors = fs.blocks(node).unwrap();
    fs.prepare_shared_ext4(node, 0..BLOCK_SIZE, false, &mut dev, &mut staging)
        .unwrap();
    fs.pin_shared(node, 1).unwrap();
    assert_eq!(fs.blocks(node), Ok(sectors));
    assert_eq!(fs.seek_ext4_range(node, &mut dev, 0, true), Err(ENXIO));

    let before = dev.bytes.clone();
    assert_eq!(
        fs.prepare_shared_ext4(node, 0..BLOCK_SIZE, true, &mut dev, &mut []),
        Err(ENOSPC)
    );
    assert!(dev.bytes == before);
    assert_eq!(
        fs.stage_shared_ext4(node, 0..BLOCK_SIZE, true, &mut dev, &mut staging),
        Ok(false)
    );
    fs.prepare_shared_ext4(
        node,
        3 * BLOCK_SIZE..4 * BLOCK_SIZE,
        true,
        &mut dev,
        &mut staging,
    )
    .unwrap();
    assert_eq!(fs.blocks(node), Ok(sectors + BLOCK_SIZE as u64 / 512));
    assert_eq!(
        fs.seek_ext4_range(node, &mut dev, 0, false),
        Ok(BLOCK_SIZE as u64)
    );
    assert_eq!(
        fs.seek_ext4_range(node, &mut dev, BLOCK_SIZE as i64, true),
        Ok((3 * BLOCK_SIZE) as u64)
    );
    assert_eq!(
        fs.seek_ext4_range(node, &mut dev, (3 * BLOCK_SIZE) as i64, false),
        Ok((4 * BLOCK_SIZE) as u64)
    );
    assert_eq!(
        fs.seek_ext4_range(node, &mut dev, (4 * BLOCK_SIZE) as i64, true),
        Err(ENXIO)
    );
    let mut zeros = [1; BLOCK_SIZE];
    assert_eq!(
        fs.read_ext4_range(node, &mut dev, (3 * BLOCK_SIZE) as u64, &mut zeros),
        Ok(BLOCK_SIZE)
    );
    assert_eq!(zeros, [0; BLOCK_SIZE]);
    fs.unpin_shared(node);
    fs.release(node).unwrap();
    fs.umount_ext4(root, &mut dev, &mut staging).unwrap();
}

#[cfg(keruba_dynamic_disk)]
#[test]
fn shared_ranges_exceed_staging_without_publishing_a_failed_admission() {
    use crate::ext4::tests::image_with_blocks;
    const PAGES: usize = 5201;
    const LEN: usize = PAGES * BLOCK_SIZE;
    let mut dev = image_with_blocks(256, 8192);
    // The new extent must expose zeroes even when free sectors held data.
    for block in 21..8192 {
        dev.block(block).fill(0xd3);
    }
    let mut fs = Vfs::new_disk_heap(|| (1 << 27, 1 << 27));
    let mut staging = vec![[0; BLOCK_SIZE]; 64];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let node = fs.open(root, b"large", OPEN).unwrap();
    fs.write(node, 0, b"seed", false).unwrap();
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    fs.truncate_ext4_range(node, LEN as u64, &mut dev, &mut staging)
        .unwrap();
    fs.pin_shared(node, PAGES).unwrap();

    let stat = fs.stat(node).unwrap();
    let free = fs.ext4_space().unwrap().free_blocks;
    let transfers = (dev.writes.len(), dev.flushes);
    assert_eq!(fs.blocks(node), Ok(8));
    assert_eq!(
        fs.stage_shared_ext4(node, 0..LEN, true, &mut dev, &mut staging[..1]),
        Err(ENOSPC)
    );
    assert_eq!(fs.stat(node), Ok(stat));
    assert_eq!(fs.blocks(node), Ok(8));
    assert_eq!(fs.ext4_space().unwrap().free_blocks, free);
    assert_eq!((dev.writes.len(), dev.flushes), transfers);

    assert_eq!(
        fs.stage_shared_ext4(node, 0..LEN, true, &mut dev, &mut staging),
        Ok(false)
    );
    assert_eq!(fs.blocks(node), Ok((PAGES * 8) as u64));
    let mut bytes = [0xff; 4];
    assert_eq!(fs.read_ext4_range(node, &mut dev, 0, &mut bytes), Ok(4));
    assert_eq!(&bytes, b"seed");
    let last = (LEN - BLOCK_SIZE) as u64;
    assert_eq!(fs.read_ext4_range(node, &mut dev, last, &mut bytes), Ok(4));
    assert_eq!(bytes, [0; 4]);

    fs.writeback_shared_ext4(
        node,
        (0..PAGES).map(|i| (i * BLOCK_SIZE, i)),
        |i, page| {
            page.fill(0xa5);
            page[..4].copy_from_slice(&(i as u32).to_le_bytes());
        },
        &mut dev,
        &mut staging,
    )
    .unwrap();
    for i in [0, 127, 4096, PAGES - 1] {
        let mut bytes = [0; 5];
        assert_eq!(
            fs.read_ext4_range(node, &mut dev, (i * BLOCK_SIZE) as u64, &mut bytes),
            Ok(5)
        );
        assert_eq!(&bytes[..4], &(i as u32).to_le_bytes());
        assert_eq!(bytes[4], 0xa5);
    }
    assert_eq!(fs.stat(node).unwrap().size, LEN as u64);
    for _ in 0..PAGES {
        fs.unpin_shared(node);
    }
    fs.release(node).unwrap();
}
