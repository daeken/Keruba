use super::*;
use crate::ext4::tests::image;
use std::vec;

const FAR: u64 = 64 * 1024 * 1024;
const PAGE: u64 = BLOCK_SIZE as u64;
const CREATE: OpenOptions = OpenOptions {
    read: true,
    write: true,
    create: true,
    exclusive: true,
    truncate: false,
    directory: false,
    nofollow: false,
    path_only: false,
    require_owner: false,
    mode: 0o644,
    umask: 0,
};

#[test]
fn large_file_crosses_cache_boundary_and_returns_to_ram() {
    let mut dev = image(256);
    let mut ram = vec![0; 2 * BLOCK_SIZE];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let n = fs.open(root, b"wide", CREATE).unwrap();
    fs.write(n, 3, b"head", false).unwrap();
    let old = fs.stat(n).unwrap();
    assert!(fs.ext4_fits(n, None));
    assert!(!fs.ext4_fits(n, Some(FAR)));
    let free = fs.statfs(n).unwrap().free;
    assert_eq!(
        fs.write_ext4_range(n, FAR - 2, b"tail", &mut dev, &mut staging),
        Ok((4, FAR + 2))
    );
    assert_eq!(fs.stat(n).unwrap().ino, old.ino);
    assert_eq!(fs.stat(n).unwrap().size, FAR + 2);
    assert_eq!(fs.statfs(n).unwrap().free, free - 2);
    assert!(fs.ext4_unloaded(n));
    let mut bytes = [9; 7];
    assert_eq!(fs.read_ext4_range(n, &mut dev, 0, &mut bytes), Ok(7));
    assert_eq!(&bytes, b"\0\0\0head");
    assert_eq!(fs.seek_ext4_range(n, &mut dev, 3, false), Ok(PAGE));
    assert_eq!(fs.seek_ext4_range(n, &mut dev, 4096, true), Ok(FAR - PAGE));
    assert_eq!(
        fs.seek_ext4_range(n, &mut dev, FAR as i64 - 2, false),
        Ok(FAR + 2)
    );
    assert_eq!(
        fs.seek_ext4_range(n, &mut dev, FAR as i64 + 2, true),
        Err(ENXIO)
    );
    assert_eq!(fs.seek_ext4_range(n, &mut dev, -1, true), Err(EINVAL));
    fs.truncate_ext4_range(n, 7, &mut dev, &mut staging)
        .unwrap();
    assert_eq!(fs.statfs(n).unwrap().free, free);
    assert!(fs.ext4_fits(n, None));
    fs.cache_ext4_file(n, &mut dev).unwrap();
    assert_eq!(fs.regular(n).unwrap(), b"\0\0\0head");
    fs.release(n).unwrap();
    fs.umount_ext4(root, &mut dev, &mut staging).unwrap();
    fs.mount_ext4_cached(root, &mut dev, true).unwrap();
    let n = fs.lookup(root, b"wide", true).unwrap();
    assert_eq!(fs.stat(n).unwrap().size, 7);
    assert_eq!(
        fs.write_ext4_range(n, FAR, b"x", &mut dev, &mut staging),
        Err(30)
    );
    assert_eq!(fs.read_ext4_range(n, &mut dev, 3, &mut bytes), Ok(4));
    assert_eq!(&bytes[..4], b"head");
}

#[test]
fn failed_range_staging_keeps_bytes_and_placement_until_retry() {
    let mut dev = image(256);
    let mut ram = vec![0; BLOCK_SIZE];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let n = fs.open(root, b"large", CREATE).unwrap();
    fs.write_ext4_range(n, FAR, b"first", &mut dev, &mut staging)
        .unwrap();
    let before = dev.bytes.clone();
    let stat = fs.stat(n).unwrap();
    let stats = fs.statfs(n).unwrap();
    assert_eq!(
        fs.write_ext4_range(n, FAR, b"other", &mut dev, &mut []),
        Err(ENOSPC)
    );
    assert_eq!(
        fs.write_ext4_range(n, MAX_SIZE, b"x", &mut dev, &mut staging),
        Err(EFBIG)
    );
    assert_eq!(
        fs.truncate_ext4_range(n, MAX_SIZE + 1, &mut dev, &mut staging),
        Err(EFBIG)
    );
    assert_eq!(fs.stat(n).unwrap(), stat);
    assert_eq!(fs.statfs(n).unwrap(), stats);
    assert!(dev.bytes == before);
    let mut bytes = [0; 5];
    assert_eq!(fs.read_ext4_range(n, &mut dev, FAR, &mut bytes), Ok(5));
    assert_eq!(&bytes, b"first");
    assert_eq!(
        fs.write_ext4_range(n, MAX_SIZE - 3, b"last", &mut dev, &mut staging),
        Ok((3, MAX_SIZE))
    );
    assert_eq!(
        fs.read_ext4_range(n, &mut dev, MAX_SIZE - 3, &mut bytes),
        Ok(3)
    );
    assert_eq!(&bytes[..3], b"las");
    dev.fail_next_write = true;
    assert_eq!(
        fs.write_ext4_range(n, FAR, b"bad", &mut dev, &mut staging),
        Err(EIO)
    );
    assert_eq!(fs.read_ext4_range(n, &mut dev, FAR, &mut bytes), Err(EIO));
    assert_eq!(fs.sync_ext4(&mut dev, &mut staging), Err(EIO));
}

#[test]
fn open_direct_file_survives_unlink_sync_write_and_final_close() {
    let mut dev = image(256);
    let mut ram = vec![0; BLOCK_SIZE];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let n = fs.open(root, b"large", CREATE).unwrap();
    fs.write_ext4_range(n, FAR, b"tail", &mut dev, &mut staging)
        .unwrap();
    fs.link(n, root, b"other").unwrap();
    fs.unlink(root, b"large", false).unwrap();
    let ino = fs.stat(n).unwrap().ino as u32;
    let held = fs.statfs(root).unwrap();
    fs.retain(n).unwrap();
    fs.unlink(root, b"other", false).unwrap();
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    assert_eq!(fs.stat(n).unwrap().nlink, 0);
    assert_eq!(fs.statfs(root).unwrap(), held);
    assert_eq!(
        u32::from_le_bytes(dev.bytes[1256..1260].try_into().unwrap()),
        ino
    );
    assert_eq!(fs.lookup(root, b"other", true), Err(ENOENT));
    fs.release(n).unwrap();
    fs.write_ext4_range(n, FAR + 2, b"ke", &mut dev, &mut staging)
        .unwrap();
    let mut bytes = [0; 4];
    assert_eq!(fs.read_ext4_range(n, &mut dev, FAR, &mut bytes), Ok(4));
    assert_eq!(&bytes, b"take");
    assert_eq!(fs.stat(n).unwrap().nlink, 0);
    fs.release(n).unwrap();
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    assert_eq!(fs.statfs(root).unwrap().free, held.free + 1);
    assert_eq!(fs.statfs(root).unwrap().free_files, held.free_files + 1);
    assert_eq!(&dev.bytes[1256..1260], &[0; 4]);
    fs.umount_ext4(root, &mut dev, &mut staging).unwrap();
}

#[test]
fn held_chain_limit_is_checked_before_unlink_and_closing_reuses_a_slot() {
    let mut dev = image(256);
    let mut ram = vec![0; BLOCK_SIZE];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 80];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let free = fs.statfs(root).unwrap();
    let mut held = [ROOT; ext4::MAX_ORPHANS];
    for n in &mut held {
        *n = fs.open(root, b"same", CREATE).unwrap();
        fs.truncate_ext4_range(*n, FAR, &mut dev, &mut staging)
            .unwrap();
        fs.unlink(root, b"same", false).unwrap();
    }
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    let next = fs.open(root, b"same", CREATE).unwrap();
    fs.truncate_ext4_range(next, FAR, &mut dev, &mut staging)
        .unwrap();
    assert_eq!(fs.unlink(root, b"same", false), Err(ENOSPC));
    assert_eq!(fs.lookup(root, b"same", true), Ok(next));
    assert_eq!(fs.stat(next).unwrap().nlink, 1);
    fs.release(held[0]).unwrap();
    fs.unlink(root, b"same", false).unwrap();
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    fs.write_ext4_range(next, FAR + 1, b"last", &mut dev, &mut staging)
        .unwrap();
    fs.release(next).unwrap();
    for n in &held[1..] {
        let mut byte = [1];
        assert_eq!(fs.read_ext4_range(*n, &mut dev, FAR - 1, &mut byte), Ok(1));
        assert_eq!(byte, [0]);
        fs.release(*n).unwrap();
    }
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    assert_eq!(fs.statfs(root).unwrap(), free);
    fs.umount_ext4(root, &mut dev, &mut staging).unwrap();
}

#[test]
fn empty_file_retains_reserved_blocks_through_growth_last_link_and_sync() {
    let mut dev = image(256);
    let mut ram = vec![0; 4 * BLOCK_SIZE];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let free = fs.statfs(root).unwrap();
    let n = fs.open(root, b"allocated", CREATE).unwrap();
    fs.fallocate_ext4(n, 1, 0, 4 * PAGE as i64, &mut dev, &mut staging)
        .unwrap();
    assert!(!fs.ext4_fits(n, None));
    assert_eq!(fs.stat(n).unwrap().size, 0);
    assert_eq!(fs.blocks(n), Ok(32));
    fs.unlink(root, b"allocated", false).unwrap();
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    assert_eq!(fs.statfs(root).unwrap().free, free.free - 4);
    fs.write_ext4_range(n, 4, b"x", &mut dev, &mut staging)
        .unwrap();
    assert_eq!(fs.stat(n).unwrap().nlink, 0);
    assert_eq!(fs.stat(n).unwrap().size, 5);
    assert_eq!(fs.blocks(n), Ok(32));
    let mut out = [1; 6];
    assert_eq!(fs.read_ext4_range(n, &mut dev, 0, &mut out), Ok(5));
    assert_eq!(out, [0, 0, 0, 0, b'x', 1]);
    fs.release(n).unwrap();
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    assert_eq!(fs.statfs(root).unwrap(), free);
    fs.umount_ext4(root, &mut dev, &mut staging).unwrap();
}

#[test]
fn exhausted_disk_converts_a_reservation_but_rejects_extra_pages() {
    let mut dev = image(256);
    let mut ram = vec![0; BLOCK_SIZE];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let n = fs.open(root, b"all", CREATE).unwrap();
    let pages = fs.statfs(n).unwrap().free;
    let end = u64::from(pages) * PAGE;
    fs.fallocate_ext4(n, 0, 0, end as i64, &mut dev, &mut staging)
        .unwrap();
    assert_eq!(fs.statfs(n).unwrap().free, 0);
    assert_eq!(fs.seek_ext4_range(n, &mut dev, 0, true), Err(ENXIO));
    let before = dev.bytes.clone();
    assert_eq!(
        fs.fallocate_ext4(n, 0, end as i64, 1, &mut dev, &mut staging),
        Err(ENOSPC)
    );
    assert!(dev.bytes == before);
    assert_eq!(
        fs.write_ext4_range(n, end - 2, b"full", &mut dev, &mut staging),
        Ok((2, end))
    );
    assert_eq!(fs.seek_ext4_range(n, &mut dev, 0, true), Ok(end - PAGE));
    fs.fallocate_ext4(n, 3, 0, PAGE as i64, &mut dev, &mut staging)
        .unwrap();
    assert_eq!(fs.statfs(n).unwrap().free, 1);
    fs.fallocate_ext4(n, 1, end as i64, 1, &mut dev, &mut staging)
        .unwrap();
    assert_eq!(fs.statfs(n).unwrap().free, 0);
    assert_eq!(fs.stat(n).unwrap().size, end);
    fs.release(n).unwrap();
    fs.umount_ext4(root, &mut dev, &mut staging).unwrap();
}

#[test]
fn resident_open_file_can_gain_reservations_and_sparse_ranges_after_unlink() {
    for persist_before in [false, true] {
        let mut dev = image(256);
        let mut ram = vec![0; 4 * BLOCK_SIZE];
        let mut fs = Vfs::new(&mut ram);
        let mut staging = vec![[0; BLOCK_SIZE]; 32];
        let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
        fs.mount_ext4_cached(root, &mut dev, false).unwrap();
        let space = fs.statfs(root).unwrap();
        let file = fs.open(root, b"scratch", CREATE).unwrap();
        fs.write(file, 0, b"kept", false).unwrap();
        if persist_before {
            fs.sync_ext4(&mut dev, &mut staging).unwrap();
        }
        fs.unlink(root, b"scratch", false).unwrap();
        fs.sync_ext4(&mut dev, &mut staging).unwrap();
        assert_eq!(fs.stat(file).unwrap().nlink, 0);
        assert_eq!(fs.statfs(root).unwrap().free, space.free - 1);
        fs.fallocate_ext4(file, 1, PAGE as i64, PAGE as i64, &mut dev, &mut staging)
            .unwrap();
        assert_eq!(fs.stat(file).unwrap().size, 4);
        assert_eq!(fs.statfs(root).unwrap().free, space.free - 2);
        fs.truncate_ext4_range(file, FAR, &mut dev, &mut staging)
            .unwrap();
        let mut data = [1; 5];
        assert_eq!(fs.read_ext4_range(file, &mut dev, 0, &mut data), Ok(5));
        assert_eq!(&data, b"kept\0");
        fs.release(file).unwrap();
        fs.sync_ext4(&mut dev, &mut staging).unwrap();
        assert_eq!(fs.statfs(root).unwrap(), space);
        fs.umount_ext4(root, &mut dev, &mut staging).unwrap();
        fs.mount_ext4_cached(root, &mut dev, true).unwrap();
        assert_eq!(fs.lookup(root, b"scratch", true), Err(ENOENT));
    }
}

#[test]
fn unnamed_files_keep_identity_through_sync_link_and_remount() {
    let mut dev = image(256);
    let mut ram = vec![0; 4 * BLOCK_SIZE];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut dev, false).unwrap();
    let space = fs.statfs(root).unwrap();
    let opts = OpenOptions {
        create: false,
        exclusive: false,
        directory: true,
        ..CREATE
    };
    let file = fs.tmpfile(root, opts).unwrap().node();
    let ino = fs.stat(file).unwrap().ino;
    assert_eq!(fs.link(file, ROOT, b"wrong-fs"), Err(EXDEV));
    fs.write_ext4_range(file, FAR, b"tail", &mut dev, &mut staging)
        .unwrap();
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    assert_eq!(fs.statfs(root).unwrap().free_files, space.free_files - 1);
    assert_eq!(fs.statfs(root).unwrap().free, space.free - 1);
    assert_eq!(fs.stat(file).unwrap().nlink, 0);
    assert_eq!(
        fs.remount_ext4(root, &mut dev, &mut staging, true, false),
        Err(EBUSY)
    );
    fs.link(file, root, b"published").unwrap();
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    fs.release(file).unwrap();
    fs.umount_ext4(root, &mut dev, &mut staging).unwrap();
    fs.mount_ext4_cached(root, &mut dev, true).unwrap();
    assert_eq!(fs.tmpfile(root, opts), Err(30));
    let recovered = fs.lookup(root, b"published", true).unwrap();
    assert_eq!(fs.stat(recovered).unwrap().ino, ino);
    assert_eq!(fs.stat(recovered).unwrap().nlink, 1);
    let mut bytes = [0; 4];
    assert_eq!(
        fs.read_ext4_range(recovered, &mut dev, FAR, &mut bytes),
        Ok(4)
    );
    assert_eq!(&bytes, b"tail");
}
