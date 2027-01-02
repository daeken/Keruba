use super::*;
use crate::ext4::tests::{Disk, image};
use std::{env, fs, io::Write};

const EROFS: i32 = 30;
const NOW: Timespec = Timespec {
    sec: 1_700_000_100,
    nsec: 0,
};

fn create(vfs: &mut Vfs<'_>, parent: Node, name: &[u8]) -> Result<Node> {
    vfs.open(
        parent,
        name,
        OpenOptions {
            read: true,
            write: true,
            create: true,
            exclusive: true,
            mode: 0o644,
            ..OpenOptions::default()
        },
    )
}

fn mounted(vfs: &mut Vfs<'_>, disk: &mut Disk) -> Node {
    let root = vfs.mkdir(ROOT, b"mnt", 0o700, 0).unwrap();
    vfs.mount_ext4(root, disk, false).unwrap();
    vfs.set_now(NOW);
    root
}

#[cfg(feature = "bootstrap")]
#[test]
fn bootstrap_stages_a_large_cached_output_and_recovers_it() {
    // Enlarge the single-group fixture to 64 MiB. Its bitmap initially
    // marks everything past the original 8 MiB image as unavailable.
    let mut disk = image(256);
    let blocks = 64 * 1024 * 1024 / BLOCK_SIZE;
    let extra = blocks - disk.bytes.len() / BLOCK_SIZE;
    disk.bytes.resize(blocks * BLOCK_SIZE, 0);
    let superblock = 1024;
    disk.bytes[superblock + 4..superblock + 8].copy_from_slice(&(blocks as u32).to_le_bytes());
    let free = u32::from_le_bytes(
        disk.bytes[superblock + 12..superblock + 16]
            .try_into()
            .unwrap(),
    );
    disk.bytes[superblock + 12..superblock + 16]
        .copy_from_slice(&(free + extra as u32).to_le_bytes());
    let group_free = u16::from_le_bytes(
        disk.bytes[BLOCK_SIZE + 12..BLOCK_SIZE + 14]
            .try_into()
            .unwrap(),
    );
    disk.bytes[BLOCK_SIZE + 12..BLOCK_SIZE + 14]
        .copy_from_slice(&(group_free + extra as u16).to_le_bytes());
    for block in blocks - extra..blocks {
        disk.bytes[2 * BLOCK_SIZE + block / 8] &= !(1 << (block % 8));
    }

    let mut ram = vec![0; 44 * 1024 * 1024];
    let mut staging = vec![[0; BLOCK_SIZE]; STAGE_BLOCKS];
    let mut vfs = Vfs::new(&mut ram);
    let root = vfs.mkdir(ROOT, b"mnt", 0o700, 0).unwrap();
    vfs.mount_ext4_cached(root, &mut disk, false).unwrap();
    let node = create(&mut vfs, root, b"artifact").unwrap();
    let data = vec![0x6d; 1024 * 1024];
    for i in 0..25 {
        assert_eq!(
            vfs.write(node, i * data.len() as u64, &data, false)
                .unwrap()
                .0,
            data.len()
        );
    }
    vfs.release(node).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    vfs.mount_ext4_cached(root, &mut disk, true).unwrap();
    let node = vfs.lookup(root, b"artifact", true).unwrap();
    let mut sample = [0; BLOCK_SIZE];
    for offset in [0, 12 * 1024 * 1024, 25 * 1024 * 1024 - BLOCK_SIZE] {
        assert_eq!(
            vfs.read_ext4_range(node, &mut disk, offset as u64, &mut sample),
            Ok(BLOCK_SIZE)
        );
        assert!(sample.iter().all(|&byte| byte == 0x6d));
    }
}

#[cfg(feature = "server-root")]
#[test]
fn server_root_preserves_foreign_metadata_during_guest_edits() {
    let mut disk = image(256);
    let mut ram = vec![0; 32 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let root = mounted(&mut vfs, &mut disk);
    let file = create(&mut vfs, root, b"file").unwrap();
    vfs.write(file, 0, b"original", false).unwrap();
    let mut raw = [0; 96];
    raw[..4].copy_from_slice(&0xea02_0000u32.to_le_bytes());
    raw[4..8].copy_from_slice(&[10, 6, 72, 0]);
    raw[12] = 20;
    raw[20..30].copy_from_slice(b"capability");
    raw[79] = 2;
    *vfs.disk_attr_mut(usize::from(file.index)) = Some(ext4::Attributes::decode(&raw).unwrap());
    assert!(vfs.readonly_ext4(file));
    assert_eq!(vfs.write(file, 0, b"other", false), Err(EROFS));
    assert_eq!(vfs.truncate(file, 0), Err(EROFS));
    assert_eq!(vfs.chmod(file, 0o700), Err(EROFS));
    assert_eq!(vfs.regular(file), Ok(b"original".as_slice()));
    let dir = vfs.mkdir(root, b"logs", 0o755, 0).unwrap();
    raw[4..].fill(0);
    raw[5] = 2;
    raw[6] = 76;
    raw[12] = 16;
    raw[80..].copy_from_slice(&[1, 0, 0, 0, 1, 0, 7, 0, 4, 0, 5, 0, 32, 0, 5, 0]);
    let acl = ext4::Attributes::decode(&raw).unwrap();
    *vfs.disk_attr_mut(usize::from(file.index)) = Some(acl);
    assert_eq!(vfs.chmod(file, 0o600), Err(95));
    vfs.chmod(file, 0o644).unwrap();
    vfs.write(file, 0, b"replaced", false).unwrap();
    assert_eq!(vfs.regular(file), Ok(b"replaced".as_slice()));
    let mut kept = [0; 96];
    vfs.disk_attr(usize::from(file.index))
        .unwrap()
        .encode(&mut kept)
        .unwrap();
    assert_eq!(kept, raw);
    *vfs.disk_attr_mut(usize::from(dir.index)) = Some(acl);
    assert!(!vfs.readonly_ext4(dir));
    assert_eq!(vfs.chmod(dir, 0o700), Err(95));
    assert_eq!(vfs.chmod(dir, 0o2755), Ok(()));
    assert!(create(&mut vfs, dir, b"entries").is_ok());
}

#[cfg(keruba_network)]
#[test]
fn network_root_devices_and_pty_slaves_stay_off_disk() {
    let mut disk = image(256);
    let mut ram = vec![0; 64 * 1024];
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let mut fs = Vfs::new(&mut ram);
    fs.mount_ext4(ROOT, &mut disk, false).unwrap();
    fs.mkdir(ROOT, b"dev", 0o755, 0).unwrap();
    fs.finish_ext4(&mut disk, &mut staging).unwrap();

    for readonly in [false, true] {
        let mut fs = Vfs::new(&mut ram);
        fs.mount_ext4(ROOT, &mut disk, readonly).unwrap();
        let dev = fs.chdir(ROOT, b"dev").unwrap();
        assert_eq!(fs.next_dirent(dev, 2).unwrap().map(|e| e.node), None);
        let before = fs.stat(dev).unwrap();
        fs.set_now(NOW);
        fs.install_root_devices().unwrap();
        #[cfg(feature = "xavier-capture")]
        {
            let frame = [0x77; 4097];
            fs.install_boot_frame(&frame).unwrap();
            let node = fs.lookup(ROOT, b"/dev/hdmi-boot.y4m", true).unwrap();
            assert!(!fs.on_ext4(node));
            let stat = fs.stat(node).unwrap();
            assert_eq!(stat.mtime, NOW);
            assert_eq!(stat.mode, S_IFREG | 0o400);
            assert_eq!(fs.regular(node).unwrap(), &frame);
            let video = fs.install_video().unwrap();
            assert_eq!(fs.install_video(), Err(EEXIST));
            assert_eq!(fs.lookup(dev, b"video0", true), Ok(video));
            assert!(!fs.on_ext4(video));
            let st = fs.stat(video).unwrap();
            assert_eq!((st.mode, st.major, st.minor), (S_IFCHR | 0o600, 81, 0));
            assert_eq!(fs.install_boot_frame(b"second"), Err(EEXIST));
            assert_eq!(fs.regular(node).unwrap(), &frame);
        }
        assert_eq!(fs.stat(dev).unwrap(), before);
        for (path, id) in [
            (&b"/dev/random"[..], (1, 8)),
            (b"/dev/urandom", (1, 9)),
            (b"/dev/ptmx", (5, 2)),
        ] {
            let node = fs.lookup(ROOT, path, true).unwrap();
            let value = fs.stat(node).unwrap();
            assert_eq!(value.mode, S_IFCHR | 0o666);
            assert_eq!((value.major, value.minor), id);
            assert!(!fs.on_ext4(node));
        }
        let dev = fs.chdir(ROOT, b"dev").unwrap();
        #[cfg(feature = "large-root")]
        assert_eq!(fs.tmpfs_for(dev).unwrap().kind, tmpfs::Kind::Devtmpfs);
        let pts = fs.chdir(dev, b"pts").unwrap();
        assert!(!fs.on_ext4(pts));
        let mut ptys = crate::pty::Ptys::new();
        let id = ptys.master(&mut fs).unwrap();
        let slave = ptys.slave_node(id).unwrap();
        assert!(!fs.on_ext4(slave));
        assert_eq!(fs.lookup(pts, b"0", false), Ok(slave));
        ptys.close(id, true, &mut fs).unwrap();
        assert_eq!(fs.lookup(pts, b"0", false), Err(ENOENT));
        fs.finish_ext4(&mut disk, &mut staging).unwrap();
    }
}

#[test]
fn tmpfs_covers_nonempty_ext4_without_changing_its_writeback() {
    let mut disk = image(256);
    let mut ram = vec![0; 64 * 1024];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = mounted(&mut fs, &mut disk);
    let state = fs.mkdir(root, b"state", 0o755, 0).unwrap();
    let destination = fs.mkdir(root, b"destination", 0o755, 0).unwrap();
    let covered = fs.mkdir(state, b"run", 0o700, 0).unwrap();
    let disk_lock = fs.mkdir(covered, b"lock", 0o700, 0).unwrap();
    let disk_file = create(&mut fs, disk_lock, b"disk").unwrap();
    fs.write(disk_file, 0, b"persistent", false).unwrap();
    fs.release(disk_file).unwrap();

    let opts = tmpfs::Options::parse(b"mode=0755,nr_inodes=800k,size=20%").unwrap();
    fs.mount_tmpfs(
        covered,
        b"tmpfs",
        MS_NODEV | MS_NOSUID | tmpfs::MS_STRICTATIME,
        opts,
    )
    .unwrap();
    let run = fs.chdir(state, b"run").unwrap();
    assert_ne!(run, covered);
    assert_eq!(fs.stat(run).unwrap().mode, S_IFDIR | 0o755);
    assert_eq!(fs.next_dirent(run, 2).unwrap().map(|e| e.node), None);
    #[cfg(not(keruba_dynamic_disk))]
    assert_eq!(fs.statfs(run).unwrap().blocks, 16);
    #[cfg(keruba_dynamic_disk)]
    assert_eq!(fs.statfs(run).unwrap().blocks, 4);
    assert_eq!(fs.statfs(run).unwrap().flags, (MS_NOSUID | MS_NODEV) as u64);
    assert_eq!(fs.chdir(run, b".."), Ok(state));
    assert_eq!(fs.unlink(state, b"run", true), Err(EBUSY));
    assert_eq!(fs.umount_ext4(root, &mut disk, &mut staging), Err(EBUSY));

    let lock = fs.mkdir(run, b"lock", 0o755, 0).unwrap();
    let file = create(&mut fs, lock, b"scratch").unwrap();
    fs.write(file, 0, b"volatile", false).unwrap();
    assert_eq!(fs.link(file, covered, b"cannot-persist"), Err(EXDEV));
    assert_eq!(
        fs.rename(lock, b"scratch", disk_lock, b"cannot-persist"),
        Err(EXDEV)
    );
    assert_eq!(fs.umount_tmpfs(run), Err(EBUSY));
    fs.release(file).unwrap();
    fs.rename(root, b"state", destination, b"renamed").unwrap();
    let mut path = [0; 128];
    let n = fs.getcwd(lock, &mut path).unwrap();
    assert_eq!(&path[..n], b"/mnt/destination/renamed/run/lock\0");
    fs.sync_ext4(&mut disk, &mut staging).unwrap();
    fs.umount_tmpfs(run).unwrap();
    assert_eq!(fs.stat(run), Err(ENOENT));
    assert_eq!(fs.chdir(state, b"run/lock"), Ok(disk_lock));
    assert_eq!(fs.stat(covered).unwrap().mode, S_IFDIR | 0o700);
    fs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    fs.mount_ext4(root, &mut disk, true).unwrap();
    let lock = fs.chdir(root, b"destination/renamed/run/lock").unwrap();
    let persisted = fs.lookup(lock, b"disk", true).unwrap();
    assert_eq!(fs.regular(persisted), Ok(&b"persistent"[..]));
    assert_eq!(fs.lookup(lock, b"scratch", true), Err(ENOENT));
}

#[test]
fn tmpfs_enforces_file_data_and_inode_limits() {
    let mut disk = image(256);
    let mut ram = vec![0; 64 * 1024];
    let mut fs = Vfs::new(&mut ram);
    let root = mounted(&mut fs, &mut disk);
    let covered = fs.mkdir(root, b"ram", 0o755, 0).unwrap();
    let options = tmpfs::Options::parse(b"size=4k,nr_inodes=3").unwrap();
    fs.mount_tmpfs(covered, b"ram", MS_NOEXEC, options).unwrap();
    let ram = fs.chdir(root, b"ram").unwrap();
    let file = create(&mut fs, ram, b"large").unwrap();
    let other = create(&mut fs, ram, b"other").unwrap();
    assert_eq!(create(&mut fs, ram, b"third"), Err(ENOSPC));
    fs.chmod(file, 0o755).unwrap();
    assert_eq!(fs.access(file, 1), Err(EACCES));
    assert_eq!(fs.access(ram, 1), Ok(()));
    assert_eq!(
        fs.write(file, 0, &[b'x'; BLOCK_SIZE + 1], false),
        Ok((BLOCK_SIZE, BLOCK_SIZE as u64))
    );
    assert_eq!(fs.write(other, 0, b"x", false), Err(ENOSPC));
    assert_eq!(fs.statfs(ram).unwrap().free, 0);
    assert_eq!(fs.statfs(ram).unwrap().free_files, 0);
    fs.truncate(file, 0).unwrap();
    assert_eq!(fs.write(other, 0, b"x", false), Ok((1, 1)));
    fs.unlink(ram, b"large", false).unwrap();
    assert_eq!(fs.statfs(ram).unwrap().free_files, 0);
    fs.release(file).unwrap();
    assert_eq!(fs.statfs(ram).unwrap().free_files, 1);
    fs.release(other).unwrap();
    fs.umount_tmpfs(ram).unwrap();
    assert_eq!(fs.chdir(root, b"ram"), Ok(covered));
}

#[test]
#[cfg(not(any(feature = "large-root", keruba_dynamic_disk)))]
fn default_disk_profile_keeps_one_tmpfs_mount_slot() {
    let mut disk = image(256);
    let mut fs = Vfs::new(&mut []);
    let root = mounted(&mut fs, &mut disk);
    let one = fs.mkdir(root, b"one", 0o755, 0).unwrap();
    let two = fs.mkdir(root, b"two", 0o755, 0).unwrap();
    fs.mount_tmpfs(one, b"tmpfs", 0, tmpfs::Options::default())
        .unwrap();
    assert_eq!(
        fs.mount_tmpfs(two, b"tmpfs", 0, tmpfs::Options::default()),
        Err(EBUSY)
    );
    let one = fs.chdir(root, b"one").unwrap();
    fs.umount_tmpfs(one).unwrap();
    fs.mount_tmpfs(two, b"tmpfs", 0, tmpfs::Options::default())
        .unwrap();
}

#[test]
fn nested_names_links_and_rename_survive_remount() {
    let mut disk = image(256);
    let mut ram = vec![0; 64 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = mounted(&mut vfs, &mut disk);
    let from = vfs.mkdir(root, b"from", 0o755, 0).unwrap();
    let to = vfs.mkdir(root, b"to", 0o755, 0).unwrap();
    let inner = vfs.mkdir(from, b"inner", 0o755, 0).unwrap();
    let file = create(&mut vfs, inner, b"blob").unwrap();
    let number = vfs.stat(file).unwrap().ino;
    assert_eq!(vfs.write(file, 0, b"disk data", false), Ok((9, 9)));
    vfs.link(file, to, b"hard").unwrap();
    vfs.release(file).unwrap();
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    vfs.rename(from, b"inner", to, b"inner").unwrap();
    vfs.rename(inner, b"blob", inner, b"data").unwrap();
    vfs.symlink(b"data", inner, b"short").unwrap();
    let mut target = b"./".repeat(32);
    target.extend_from_slice(b"data");
    vfs.symlink(&target, inner, b"long").unwrap();
    assert_eq!(vfs.stat(from).unwrap().nlink, 2);
    assert_eq!(vfs.stat(to).unwrap().nlink, 3);
    vfs.unlink(root, b"from", true).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    assert_eq!(vfs.stat(root).unwrap().mode, S_IFDIR | 0o700);
    assert_eq!(disk.fs_state(), 1);
    assert_eq!(vfs.lookup(root, b"to", true), Err(ENOENT));

    vfs.mount_ext4(root, &mut disk, true).unwrap();
    let to = vfs.lookup(root, b"to", true).unwrap();
    let inner = vfs.lookup(to, b"inner", true).unwrap();
    let file = vfs.lookup(inner, b"data", true).unwrap();
    assert_eq!(vfs.lookup(inner, b"short", true), Ok(file));
    assert_eq!(vfs.lookup(inner, b"long", true), Ok(file));
    assert_eq!(vfs.lookup(to, b"hard", true), Ok(file));
    assert_eq!(vfs.lookup(root, b"from", true), Err(ENOENT));
    assert_eq!(vfs.lookup(inner, b"..", true), Ok(to));
    assert_eq!(vfs.lookup(root, b"..", true), Ok(ROOT));
    let target_dirent = vfs.next_dirent(inner, 1).unwrap().unwrap();
    assert_eq!(
        (target_dirent.node, target_dirent.name),
        (to, b"..".as_slice())
    );
    let link = vfs.lookup(inner, b"long", false).unwrap();
    assert_eq!(vfs.readlink(link), Ok(target.as_slice()));
    assert_eq!(vfs.stat(file).unwrap().ino, number);
    assert_eq!(vfs.stat(file).unwrap().nlink, 2);
    assert_eq!(vfs.regular(file), Ok(b"disk data".as_slice()));
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
}

#[test]
fn final_unlink_keeps_the_open_node_and_defers_inode_number_reuse() {
    let mut disk = image(256);
    let mut ram = vec![0; 32 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 16];
    let root = mounted(&mut vfs, &mut disk);
    let file = create(&mut vfs, root, b"name").unwrap();
    let number = vfs.stat(file).unwrap().ino;
    vfs.write(file, 0, b"old", false).unwrap();
    vfs.link(file, root, b"other").unwrap();
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    vfs.unlink(root, b"name", false).unwrap();
    assert_eq!(vfs.stat(file).unwrap().nlink, 1);
    vfs.unlink(root, b"other", false).unwrap();
    assert_eq!(vfs.stat(file).unwrap().nlink, 0);
    assert_eq!(vfs.lookup(root, b"name", true), Err(ENOENT));
    let replacement = create(&mut vfs, root, b"name").unwrap();
    assert_ne!(vfs.stat(replacement).unwrap().ino, number);
    vfs.write(replacement, 0, b"new", false).unwrap();
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    assert_eq!(vfs.regular(file), Ok(b"old".as_slice()));
    assert_eq!(vfs.write(file, 0, b"held", false), Ok((4, 4)));
    assert_eq!(vfs.regular(replacement), Ok(b"new".as_slice()));
    assert_eq!(vfs.umount_ext4(root, &mut disk, &mut staging), Err(EBUSY));
    vfs.release(file).unwrap();
    let recycled = create(&mut vfs, root, b"recycled").unwrap();
    assert_eq!(vfs.stat(recycled).unwrap().ino, number);
    assert_ne!(recycled, file);
    assert_eq!(vfs.regular(file), Err(ENOENT));
    vfs.release(recycled).unwrap();
    vfs.release(replacement).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    vfs.mount_ext4(root, &mut disk, true).unwrap();
    assert_eq!(vfs.lookup(root, b"other", true), Err(ENOENT));
    let recycled = vfs.lookup(root, b"recycled", true).unwrap();
    let replacement = vfs.lookup(root, b"name", true).unwrap();
    assert_eq!(vfs.stat(recycled).unwrap().ino, number);
    assert_eq!(vfs.regular(recycled), Ok(&b""[..]));
    assert_eq!(vfs.regular(replacement), Ok(b"new".as_slice()));
}

#[test]
fn sparse_zero_blocks_inodes_and_metadata_round_trip() {
    let mut disk = image(256);
    let mut ram = vec![0; 64 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 16];
    let root = mounted(&mut vfs, &mut disk);
    let file = create(&mut vfs, root, b"sparse").unwrap();
    let block = BLOCK_SIZE as u64;
    vfs.write(file, 0, b"prefix", false).unwrap();
    vfs.write(file, 2 * block, &[0], false).unwrap();
    vfs.truncate(file, 4 * block).unwrap();
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    vfs.chown(file, Some(0x12345), Some(0xabcde)).unwrap();
    vfs.chmod(file, 0o604).unwrap();
    let atime = Timespec {
        sec: -1,
        nsec: 999_999_999,
    };
    let mtime = Timespec {
        sec: 0x8000_0000,
        nsec: 123_456_789,
    };
    vfs.set_times(file, Some(atime), Some(mtime)).unwrap();
    let metadata = vfs.stat(file).unwrap();
    assert_eq!(
        vfs.set_times(
            file,
            Some(Timespec {
                sec: 0x3_8000_0000,
                nsec: 0
            }),
            None
        ),
        Err(EOVERFLOW)
    );
    assert_eq!(vfs.stat(file), Ok(metadata));
    vfs.release(file).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    vfs.mount_ext4(root, &mut disk, false).unwrap();
    let file = vfs.lookup(root, b"sparse", true).unwrap();
    assert_eq!(vfs.stat(file).unwrap(), metadata);
    assert_eq!(vfs.blocks(file), Ok(16));
    assert_eq!(vfs.seek(file, 0, 0, 4), Ok(block));
    assert_eq!(vfs.seek(file, 0, block as i64, 3), Ok(2 * block));
    assert_eq!(vfs.seek(file, 0, (2 * block) as i64, 4), Ok(3 * block));
    assert_eq!(&vfs.regular(file).unwrap()[..6], b"prefix");
    assert!(
        vfs.regular(file).unwrap()[6..]
            .iter()
            .all(|&byte| byte == 0)
    );
    vfs.truncate(file, 3).unwrap();
    vfs.truncate(file, 4 * block).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();

    vfs.mount_ext4(root, &mut disk, true).unwrap();
    let file = vfs.lookup(root, b"sparse", true).unwrap();
    assert_eq!(vfs.stat(file).unwrap().size, 4 * block);
    assert_eq!(vfs.blocks(file), Ok(8));
    assert_eq!(vfs.seek(file, 0, block as i64, 3), Err(ENXIO));
    assert_eq!(&vfs.regular(file).unwrap()[..6], b"pre\0\0\0");
}

#[test]
fn malformed_directory_rolls_back_partially_imported_cache() {
    let mut disk = image(256);
    let mut volume = Volume::open(&mut disk).unwrap();
    volume.begin(&mut disk).unwrap();
    let data = vec![b'd'; 16 * 1024];
    let number = volume
        .create(
            &mut disk,
            Metadata {
                mode: S_IFREG as u16 | 0o644,
                links: 1,
                size: data.len() as u64,
                ..Metadata::default()
            },
            &data,
        )
        .unwrap();
    let mut directory = [0; BLOCK_SIZE];
    let duplicate_names = [(number, S_IFREG, b"same".as_slice()); 2];
    dir::encode(
        ROOT_INO,
        ROOT_INO,
        duplicate_names.into_iter(),
        BLOCK_SIZE,
        &mut directory,
    )
    .unwrap();
    let metadata = volume.stat(&mut disk, ROOT_INO).unwrap();
    volume
        .replace(&mut disk, ROOT_INO, metadata, &directory)
        .unwrap();
    volume.finish(&mut disk).unwrap();
    let mut ram = vec![0; 24 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let previous = create(&mut vfs, ROOT, b"previous").unwrap();
    vfs.write(previous, 0, b"RAM", false).unwrap();
    let root = vfs.mkdir(ROOT, b"mnt", 0o700, 0).unwrap();
    let covered = vfs.stat(root).unwrap();
    let serial = vfs.last_entry;
    let old_writes = disk.writes.len();
    assert_eq!(vfs.mount_ext4(root, &mut disk, false), Err(EIO));
    assert_eq!(vfs.ext4_root(), None);
    assert_eq!(vfs.stat(root), Ok(covered));
    assert_eq!(vfs.lookup(root, b"same", true), Err(ENOENT));
    assert_eq!(vfs.regular(previous), Ok(b"RAM".as_slice()));
    assert_eq!(vfs.last_entry, serial);
    assert_eq!(disk.writes.len(), old_writes);
    assert_eq!(disk.fs_state(), 1);
    let large = vec![b'x'; 20 * 1024];
    let temp = create(&mut vfs, root, b"temp").unwrap();
    assert_eq!(
        vfs.write(temp, 0, &large, false),
        Ok((large.len(), large.len() as u64))
    );
}

#[test]
fn allocated_inode_missing_from_the_namespace_blocks_a_writable_mount() {
    let mut disk = image(256);
    let mut volume = Volume::open(&mut disk).unwrap();
    volume.begin(&mut disk).unwrap();
    volume
        .create(
            &mut disk,
            Metadata {
                mode: (S_IFREG | 0o644) as u16,
                links: 1,
                ..Metadata::default()
            },
            &[],
        )
        .unwrap();
    volume.finish(&mut disk).unwrap();
    let writes = disk.writes.len();
    let mut fs = Vfs::new(&mut []);
    assert_eq!(fs.mount_ext4_cached(ROOT, &mut disk, false), Err(EIO));
    assert_eq!(disk.writes.len(), writes);
    assert_eq!(disk.fs_state(), 1);
    assert_eq!(fs.ext4_root(), None);
}

#[test]
#[cfg(not(any(feature = "server-root", keruba_dynamic_disk)))]
fn large_namespace_uses_its_last_inode_and_last_name_across_remount() {
    let mut disk = image(4096.max(MAX_INODES as u32 + 16));
    let mut ram = vec![0; 32_768.max(MAX_INODES * 16)];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 256.max(MAX_INODES / 16 + 64)];
    let root = mounted(&mut vfs, &mut disk);
    // RAM root and mountpoint occupy two slots and one name.
    let files = MAX_INODES - 2;
    let aliases = MAX_DIRENTS - files - 1;
    for i in 0..files {
        vfs.symlink(b"/bin/busybox", root, format!("app{i}").as_bytes())
            .unwrap();
    }
    assert!(vfs.ext4_space().unwrap().free_inodes > 0);
    assert_eq!(vfs.symlink(b"x", root, b"no-slot"), Err(ENOSPC));
    let last = format!("app{}", files - 1);
    let high = vfs.lookup(root, last.as_bytes(), false).unwrap();
    for i in 0..aliases {
        vfs.link(high, root, format!("link{i}").as_bytes()).unwrap();
    }
    assert_eq!(vfs.link(high, root, b"no-name"), Err(ENOSPC));
    let ino = vfs.stat(high).unwrap().ino;
    assert!(ino > 1000);
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    vfs.mount_ext4_cached(root, &mut disk, false).unwrap();
    let tail = format!("link{}", aliases - 1);
    let high = vfs.lookup(root, tail.as_bytes(), false).unwrap();
    let stat = vfs.stat(high).unwrap();
    assert_eq!(stat.ino, ino);
    assert_eq!(stat.nlink as usize, aliases + 1);
    assert_eq!(vfs.readlink(high).unwrap(), b"/bin/busybox");
    vfs.unlink(root, b"app0", false).unwrap();
    vfs.symlink(b"replacement", root, b"reuse").unwrap();
    let reuse = vfs.lookup(root, b"reuse", false).unwrap();
    assert_eq!(vfs.stat(reuse).unwrap().ino, u64::from(FIRST_INO));
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
}

#[test]
fn inode_capacity_and_immediate_reuse_match_statfs() {
    let mut disk = image(256);
    let mut ram = vec![0; 16 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = mounted(&mut vfs, &mut disk);
    let total = vfs.ext4_space().unwrap().free_inodes;
    assert_eq!(total, 246);
    for i in 0..total {
        let name = format!("file-{i:03}");
        let file = create(&mut vfs, root, name.as_bytes()).unwrap();
        assert_eq!(vfs.stat(file).unwrap().ino, u64::from(FIRST_INO + i));
        vfs.release(file).unwrap();
    }
    assert_eq!(vfs.ext4_space().unwrap().free_inodes, 0);
    assert_eq!(create(&mut vfs, root, b"overflow"), Err(ENOSPC));
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    vfs.unlink(root, b"file-000", false).unwrap();
    assert_eq!(vfs.ext4_space().unwrap().free_inodes, 1);
    let replacement = create(&mut vfs, root, b"replacement").unwrap();
    assert_eq!(vfs.stat(replacement).unwrap().ino, u64::from(FIRST_INO));
    vfs.release(replacement).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    assert_eq!(Volume::open(&mut disk).unwrap().free_inodes(), 0);
    vfs.mount_ext4(root, &mut disk, true).unwrap();
    assert_eq!(vfs.lookup(root, b"file-000", true), Err(ENOENT));
    assert!(vfs.lookup(root, b"replacement", true).is_ok());
    assert!(vfs.lookup(root, b"file-245", true).is_ok());
}

#[test]
fn full_disk_short_writes_and_truncate_reclaim_blocks() {
    let mut disk = image(256);
    let mut ram = vec![0; 12 * 1024 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 2048];
    let root = mounted(&mut vfs, &mut disk);
    let free = vfs.ext4_space().unwrap().free_blocks as usize;
    assert!(free > 1);
    let filler = create(&mut vfs, root, b"fill").unwrap();
    let data = vec![0xa7; (free - 1) * BLOCK_SIZE];
    assert_eq!(
        vfs.write(filler, 0, &data, false),
        Ok((data.len(), data.len() as u64))
    );
    let victim = create(&mut vfs, root, b"last").unwrap();
    assert_eq!(
        vfs.write(victim, 0, &[b'z'; 2 * BLOCK_SIZE], false),
        Ok((BLOCK_SIZE, BLOCK_SIZE as u64))
    );
    assert_eq!(vfs.write(victim, 0, b"z", true), Err(ENOSPC));
    assert_eq!(vfs.mkdir(root, b"full-dir", 0o755, 0), Err(ENOSPC));
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 0);
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    let shorter = (data.len() - BLOCK_SIZE) as u64;
    vfs.truncate(filler, shorter).unwrap();
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 1);
    assert_eq!(
        vfs.write(victim, 0, b"z", true),
        Ok((1, BLOCK_SIZE as u64 + 1))
    );
    vfs.release(victim).unwrap();
    vfs.release(filler).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    assert_eq!(Volume::open(&mut disk).unwrap().free_blocks(), 0);
}

#[test]
fn unlinked_file_reserves_space_through_sync_and_final_close() {
    let mut disk = image(256);
    let mut ram = vec![0; 12 * 1024 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 2048];
    let root = mounted(&mut vfs, &mut disk);
    let file = create(&mut vfs, root, b"old").unwrap();
    let filler = create(&mut vfs, root, b"fill").unwrap();
    let free = vfs.ext4_space().unwrap().free_blocks as usize;
    vfs.write(file, 0, b"still open", false).unwrap();
    vfs.write(filler, 0, &vec![1; (free - 2) * BLOCK_SIZE], false)
        .unwrap();
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    let old = vfs.ext4_space().unwrap();
    assert_eq!(old.free_blocks, 1);
    vfs.retain(file).unwrap();
    vfs.unlink(root, b"old", false).unwrap();
    assert_eq!(vfs.ext4_space(), Some(old));
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    assert_eq!(vfs.ext4_space(), Some(old));
    let page = BLOCK_SIZE as u64;
    assert_eq!(
        vfs.write(file, page, &vec![2; 2 * BLOCK_SIZE], false),
        Ok((BLOCK_SIZE, 2 * page))
    );
    assert_eq!(vfs.write(file, 0, b"!", true), Err(ENOSPC));
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    vfs.release(file).unwrap();
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 0);
    assert_eq!(vfs.write(filler, 0, b"!", true), Err(ENOSPC));
    vfs.release(file).unwrap();
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 2);
    assert_eq!(vfs.ext4_space().unwrap().free_inodes, old.free_inodes + 1);
    vfs.write(filler, 0, &vec![3; 2 * BLOCK_SIZE], true)
        .unwrap();
    vfs.release(filler).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    assert_eq!(Volume::open(&mut disk).unwrap().free_blocks(), 0);
}

#[test]
fn fragmented_final_blocks_reserve_extent_leaves_before_writeback() {
    let mut disk = image(256);
    let mut ram = vec![0; 12 * 1024 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 2048];
    let root = mounted(&mut vfs, &mut disk);
    for name in b'a'..=b'j' {
        let file = create(&mut vfs, root, &[name]).unwrap();
        vfs.write(file, 0, &[name], false).unwrap();
        vfs.release(file).unwrap();
    }
    let victim = create(&mut vfs, root, b"target").unwrap();
    let filler = create(&mut vfs, root, b"fill").unwrap();
    let fill = vfs.ext4_space().unwrap().free_blocks as usize * BLOCK_SIZE;
    assert_eq!(
        vfs.write(filler, 0, &vec![0x41; fill], false).unwrap().0,
        fill
    );
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 0);
    for name in b"acegi" {
        vfs.unlink(root, &[*name], false).unwrap();
    }
    // Admission includes the pending deletes. A failed staging attempt
    // must leave the published maps in place, so a retry gives the same answer.
    let data = vec![0x5a; BLOCK_SIZE * 5];
    let end = 4 * BLOCK_SIZE;
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 5);
    assert_eq!(vfs.write(victim, 0, &data, false), Ok((end, end as u64)));
    assert_eq!(vfs.sync_ext4(&mut disk, &mut staging[..1]), Err(ENOSPC));
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 1);
    vfs.truncate(victim, 0).unwrap();
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 5);
    // Four extents fit inline. The fifth data page would also need a leaf.
    assert_eq!(vfs.write(victim, 0, &data, false), Ok((end, end as u64)));
    assert_eq!(vfs.write(victim, 0, b"!", true), Err(ENOSPC));
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 1);
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    vfs.truncate(filler, (fill - BLOCK_SIZE) as u64).unwrap();
    assert_eq!(
        vfs.write(victim, 0, &data[end..], true),
        Ok((BLOCK_SIZE, data.len() as u64))
    );
    assert_eq!(vfs.blocks(victim), Ok(6 * 8));
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 0);
    vfs.release(victim).unwrap();
    vfs.release(filler).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    let vol = Volume::open(&mut disk).unwrap();
    assert_eq!(vol.free_blocks(), 0);
}

fn long_name(suffix: u8) -> [u8; NAME_MAX] {
    let mut name = [b'x'; NAME_MAX];
    name[0] = b'a' + suffix;
    name
}

#[test]
fn directory_growth_reserves_packed_records_and_rename_can_reuse_source_space() {
    let mut disk = image(256);
    let mut ram = vec![0; 12 * 1024 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 2048];
    let root = mounted(&mut vfs, &mut disk);
    let from = vfs.mkdir(root, b"from", 0o755, 0).unwrap();
    let to = vfs.mkdir(root, b"to", 0o755, 0).unwrap();
    let anchor = create(&mut vfs, root, b"anchor").unwrap();
    for i in 0..16 {
        vfs.link(anchor, from, &long_name(i)).unwrap();
        if i != 15 {
            vfs.link(anchor, to, &long_name(i)).unwrap();
        }
    }
    let short = create(&mut vfs, to, b"short").unwrap();
    vfs.release(short).unwrap();
    let filler = create(&mut vfs, root, b"filler").unwrap();
    let free = vfs.ext4_space().unwrap().free_blocks as usize;
    let data = vec![0xab; (free - 1) * BLOCK_SIZE];
    vfs.write(filler, 0, &data, false).unwrap();
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 1);
    // A child directory or long symlink consumes a block as well as its entry.
    assert_eq!(vfs.mkdir(to, &long_name(20), 0o755, 0), Err(ENOSPC));
    assert_eq!(vfs.symlink(&[b't'; 60], to, &long_name(20)), Err(ENOSPC));
    assert_eq!(
        vfs.write(filler, 0, &[b'e'; BLOCK_SIZE], true),
        Ok((BLOCK_SIZE, (data.len() + BLOCK_SIZE) as u64))
    );
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 0);
    let before = vfs.stat(anchor).unwrap();
    assert_eq!(create(&mut vfs, to, &long_name(20)), Err(ENOSPC));
    assert_eq!(vfs.link(anchor, to, &long_name(20)), Err(ENOSPC));
    assert_eq!(vfs.rename(to, b"short", to, &long_name(20)), Err(ENOSPC));
    assert_eq!(vfs.stat(anchor), Ok(before));
    assert_eq!(vfs.lookup(to, &long_name(20), true), Err(ENOENT));
    assert_eq!(vfs.lookup(to, b"short", true), Ok(short));

    // Moving the last record out of the source frees the block needed by the destination.
    vfs.rename(from, &long_name(15), to, &long_name(20))
        .unwrap();
    assert_eq!(vfs.stat(from).unwrap().size, BLOCK_SIZE as u64);
    assert_eq!(vfs.stat(to).unwrap().size, 2 * BLOCK_SIZE as u64);
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 0);
    vfs.release(anchor).unwrap();
    vfs.release(filler).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    vfs.mount_ext4(root, &mut disk, true).unwrap();
    let from = vfs.lookup(root, b"from", true).unwrap();
    let to = vfs.lookup(root, b"to", true).unwrap();
    let anchor = vfs.lookup(root, b"anchor", true).unwrap();
    assert_eq!(vfs.lookup(from, &long_name(15), true), Err(ENOENT));
    assert_eq!(vfs.lookup(to, &long_name(20), true), Ok(anchor));
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 0);
}

#[test]
fn rename_can_reuse_blocks_only_after_the_last_link_and_reference() {
    let mut disk = image(256);
    let mut ram = vec![0; 12 * 1024 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 2048];
    let root = mounted(&mut vfs, &mut disk);
    let to = vfs.mkdir(root, b"to", 0o755, 0).unwrap();
    let from = vfs.mkdir(root, b"from", 0o755, 0).unwrap();
    let anchor = create(&mut vfs, root, b"anchor").unwrap();
    let victim_name = [b'v'; 104];
    // These record sizes exactly fill two blocks. Moving the victim's name
    // to the source's later slot leaves slack and requires a third block.
    for i in 0..15 {
        vfs.link(anchor, to, &long_name(i)).unwrap();
    }
    let victim = create(&mut vfs, to, &victim_name).unwrap();
    vfs.write(victim, 0, b"old", false).unwrap();
    vfs.link(victim, root, b"victim-alias").unwrap();
    for i in 15..30 {
        vfs.link(anchor, to, &long_name(i)).unwrap();
    }
    vfs.link(anchor, to, &[b'e'; 128]).unwrap();
    vfs.release(anchor).unwrap();
    let source = create(&mut vfs, from, b"source").unwrap();
    vfs.release(source).unwrap();
    let filler = create(&mut vfs, root, b"filler").unwrap();
    let free = vfs.ext4_space().unwrap().free_blocks as usize;
    let data = vec![0xab; free * BLOCK_SIZE];
    vfs.write(filler, 0, &data, false).unwrap();
    vfs.release(filler).unwrap();
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 0);
    assert_eq!(vfs.stat(to).unwrap().size, 2 * BLOCK_SIZE as u64);
    assert_eq!(vfs.rename(from, b"source", to, &victim_name), Err(ENOSPC));
    assert_eq!(vfs.lookup(from, b"source", true), Ok(source));
    assert_eq!(vfs.lookup(to, &victim_name, true), Ok(victim));
    vfs.unlink(root, b"victim-alias", false).unwrap();
    assert_eq!(vfs.rename(from, b"source", to, &victim_name), Err(ENOSPC));
    assert_eq!(vfs.regular(victim), Ok(b"old".as_slice()));
    vfs.release(victim).unwrap();
    vfs.rename(from, b"source", to, &victim_name).unwrap();
    assert_eq!(vfs.lookup(to, &victim_name, true), Ok(source));
    assert_eq!(vfs.stat(to).unwrap().size, 3 * BLOCK_SIZE as u64);
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    assert_eq!(Volume::open(&mut disk).unwrap().free_blocks(), 0);
}

#[test]
fn sparse_writes_budget_extent_leaves_and_stop_at_the_last_fitting_page() {
    let mut disk = image(256);
    let mut ram = vec![0; 12 * 1024 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 2048];
    let root = mounted(&mut vfs, &mut disk);
    let file = create(&mut vfs, root, b"sparse").unwrap();
    let block = BLOCK_SIZE as u64;
    for page in [0, 2, 4, 6] {
        vfs.write(file, page * block, b"x", false).unwrap();
    }
    let filler = create(&mut vfs, root, b"filler").unwrap();
    let free = vfs.ext4_space().unwrap().free_blocks as usize;
    let filler_len = (free - 1) * BLOCK_SIZE;
    let data = vec![0xfa; filler_len];
    assert_eq!(
        vfs.write(filler, 0, &data, false),
        Ok((filler_len, filler_len as u64))
    );
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 1);
    assert_eq!(vfs.write(file, 8 * block, b"x", false), Err(ENOSPC));
    assert_eq!(vfs.stat(file).unwrap().size, 6 * block + 1);
    assert_eq!(
        vfs.write(file, 7 * block - 3, &[b'w'; BLOCK_SIZE + 8], false),
        Ok((BLOCK_SIZE + 3, 8 * block))
    );
    assert_eq!(vfs.blocks(file), Ok(5 * 8));
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 0);

    vfs.truncate(filler, filler_len as u64 - 2 * block).unwrap();
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 2);
    assert_eq!(
        vfs.write(file, 9 * block, b"x", false),
        Ok((1, 9 * block + 1))
    );
    assert_eq!(vfs.blocks(file), Ok(7 * 8));
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 0);
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    assert_eq!(vfs.blocks(file), Ok(7 * 8));
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 0);
    vfs.truncate(file, 3 * block).unwrap();
    assert_eq!(vfs.blocks(file), Ok(2 * 8));
    assert_eq!(vfs.ext4_space().unwrap().free_blocks, 5);
    vfs.release(file).unwrap();
    vfs.release(filler).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    assert_eq!(Volume::open(&mut disk).unwrap().free_blocks(), 5);
}

#[test]
fn mount_boundaries_busy_references_and_readonly_mutations() {
    let mut disk = image(256);
    let mut ram = vec![0; 32 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 16];
    let root = vfs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
    let subdir = vfs.mkdir(root, b"subdir", 0o755, 0).unwrap();
    assert_eq!(vfs.mount_ext4(root, &mut disk, false), Err(EBUSY));
    vfs.unlink(root, b"subdir", true).unwrap();
    assert_eq!(vfs.stat(subdir), Err(ENOENT));
    vfs.retain(root).unwrap();
    assert_eq!(vfs.mount_ext4(root, &mut disk, false), Err(EBUSY));
    vfs.release(root).unwrap();
    let ramfile = create(&mut vfs, ROOT, b"ram").unwrap();
    vfs.mount_ext4(root, &mut disk, false).unwrap();
    let diskfile = create(&mut vfs, root, b"disk").unwrap();
    vfs.write(diskfile, 0, b"data", false).unwrap();
    assert_eq!(vfs.link(ramfile, root, b"outside"), Err(EXDEV));
    assert_eq!(vfs.link(diskfile, ROOT, b"inside"), Err(EXDEV));
    assert_eq!(vfs.rename(ROOT, b"ram", root, b"outside"), Err(EXDEV));
    assert_eq!(vfs.rename(root, b"disk", ROOT, b"inside"), Err(EXDEV));
    assert_eq!(vfs.unlink(ROOT, b"mnt", true), Err(EBUSY));
    assert_eq!(vfs.rename(ROOT, b"mnt", ROOT, b"move"), Err(EBUSY));
    assert_eq!(vfs.umount_ext4(root, &mut disk, &mut staging), Err(EBUSY));
    vfs.release(diskfile).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    let old_writes = disk.writes.len();
    let old_flushes = disk.flushes;
    vfs.mount_ext4(root, &mut disk, true).unwrap();
    assert!(vfs.ext4_space().unwrap().readonly);
    let diskfile = vfs.lookup(root, b"disk", true).unwrap();
    let stats = vfs.stat(diskfile).unwrap();
    let mut buf = [0; 4];
    assert_eq!(vfs.read(diskfile, 0, &mut buf), Ok(4));
    assert_eq!(&buf, b"data");
    assert_eq!(vfs.stat(diskfile), Ok(stats));
    assert_eq!(vfs.write(diskfile, 0, b"fail", false), Err(EROFS));
    assert_eq!(vfs.truncate(diskfile, 0), Err(EROFS));
    assert_eq!(vfs.chmod(diskfile, 0), Err(EROFS));
    assert_eq!(vfs.chown(diskfile, Some(42), None), Err(EROFS));
    assert_eq!(vfs.set_times(diskfile, Some(NOW), None), Err(EROFS));
    assert_eq!(vfs.mkdir(root, b"dir", 0o755, 0), Err(EROFS));
    assert_eq!(vfs.symlink(b"disk", root, b"sym"), Err(EROFS));
    assert_eq!(vfs.link(diskfile, root, b"hard"), Err(EROFS));
    assert_eq!(vfs.unlink(root, b"disk", false), Err(EROFS));
    assert_eq!(create(&mut vfs, root, b"create"), Err(EROFS));
    vfs.write(ramfile, 0, b"works", false).unwrap();
    vfs.release(ramfile).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    assert_eq!(disk.writes.len(), old_writes);
    assert_eq!(disk.flushes, old_flushes);
    assert_eq!(disk.fs_state(), 1);
}

#[test]
fn staged_directory_stream_rejects_an_early_or_late_end_without_publishing() {
    let mut disk = image(256);
    let mut live = Volume::open(&mut disk).unwrap();
    live.begin(&mut disk).unwrap();
    let unchanged = disk.bytes.clone();
    let mut scratch = vec![[0; BLOCK_SIZE]; 16];
    let mode = (S_IFDIR | 0o755) as u16;
    let meta = |blocks: u64| Metadata {
        mode,
        links: 2,
        size: blocks * BLOCK_SIZE as u64,
        ..Metadata::default()
    };
    for (claimed, supplied) in [(2, 1), (1, 2), (3, 2)] {
        let (mut staged, ordered) = live.stage().unwrap();
        let mut batch = batch::Batch::new(&mut disk, &mut scratch, ordered);
        let mut count = 0;
        let result = staged.store_directory(&mut batch, FIRST_INO, false, meta(claimed), |out| {
            count += 1;
            out.fill(count as u8);
            Ok(count < supplied)
        });
        assert_eq!(result, Err(EIO));
        assert_eq!(count, claimed.min(supplied));
        assert_eq!(disk.bytes, unchanged);
    }
    // A failed stream leaves the live volume writable.
    let mut called = 0;
    let malformed = Metadata {
        mode: S_IFREG as u16,
        ..meta(1)
    };
    assert_eq!(
        live.store_directory(&mut disk, FIRST_INO, false, malformed, |_| {
            called += 1;
            Ok(false)
        }),
        Err(EINVAL)
    );
    assert_eq!(called, 0);
    assert_eq!(disk.bytes, unchanged);
    live.finish(&mut disk).unwrap();
    assert_eq!(disk.fs_state(), 1);
}

#[test]
fn multiblock_directory_can_retry_and_reopen_with_the_same_links() {
    let mut disk = image(256);
    let mut ram = vec![0; 64 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let root = mounted(&mut vfs, &mut disk);
    let dir = vfs.mkdir(root, b"aliases", 0o755, 0).unwrap();
    let anchor = create(&mut vfs, root, b"anchor").unwrap();
    let name = |i: usize| {
        let mut name = [b'x'; NAME_MAX];
        name[..4].copy_from_slice(std::format!("{i:04}").as_bytes());
        name
    };
    for i in 0..512 {
        vfs.link(anchor, dir, &name(i)).unwrap();
    }
    let size = vfs.disk_directory_size(dir);
    assert!(size > 128 * 1024);
    vfs.release(anchor).unwrap();
    let unchanged = disk.bytes.clone();
    let mut scratch = vec![[0; BLOCK_SIZE]; 128];
    assert_eq!(vfs.sync_ext4(&mut disk, &mut scratch[..8]), Err(ENOSPC));
    assert_eq!(disk.bytes, unchanged);
    vfs.sync_ext4(&mut disk, &mut scratch).unwrap();
    // Write the same directory again on the replacement path.
    let anchor = vfs.lookup(root, b"anchor", true).unwrap();
    vfs.link(anchor, dir, &name(512)).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut scratch).unwrap();
    assert_eq!(disk.fs_state(), 1);
    vfs.mount_ext4(root, &mut disk, true).unwrap();
    let dir = vfs.lookup(root, b"aliases", true).unwrap();
    let anchor = vfs.lookup(root, b"anchor", true).unwrap();
    assert!(vfs.disk_directory_size(dir) >= size);
    for i in 0..=512 {
        assert_eq!(vfs.lookup(dir, &name(i), true), Ok(anchor));
    }
    vfs.umount_ext4(root, &mut disk, &mut scratch).unwrap();
}

#[test]
fn staging_enospc_does_not_publish_and_can_be_retried() {
    let mut disk = image(256);
    let mut ram = vec![0; 32 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let root = mounted(&mut vfs, &mut disk);
    let file = create(&mut vfs, root, b"pending").unwrap();
    vfs.write(file, 0, b"staged data", false).unwrap();
    let unchanged = disk.bytes.clone();
    let before = vfs.ext4_space().unwrap();
    assert_eq!(
        vfs.sync_ext4(&mut disk, &mut [[0; BLOCK_SIZE]; 1]),
        Err(ENOSPC)
    );
    assert_eq!(disk.bytes, unchanged);
    assert_eq!(vfs.ext4_space(), Some(before));
    assert_eq!(vfs.regular(file), Ok(b"staged data".as_slice()));
    let mut staging = vec![[0; BLOCK_SIZE]; 16];
    vfs.release(file).unwrap();
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    vfs.mount_ext4(root, &mut disk, true).unwrap();
    let file = vfs.lookup(root, b"pending", true).unwrap();
    assert_eq!(vfs.regular(file), Ok(b"staged data".as_slice()));
}

#[test]
fn write_and_flush_errors_poison_the_mount_and_leave_the_disk_dirty() {
    for write_failure in [true, false] {
        let mut disk = image(256);
        let mut ram = vec![0; 32 * 1024];
        let mut vfs = Vfs::new(&mut ram);
        let mut staging = vec![[0; BLOCK_SIZE]; 16];
        let root = mounted(&mut vfs, &mut disk);
        let file = create(&mut vfs, root, b"pending").unwrap();
        vfs.write(file, 0, b"staged", false).unwrap();
        vfs.release(file).unwrap();
        disk.fail_next_write = write_failure;
        disk.fail_next_flush = !write_failure;
        assert_eq!(vfs.sync_ext4(&mut disk, &mut staging), Err(EIO));
        assert!(vfs.ext4_space().unwrap().readonly);
        assert!(vfs.readonly_ext4(file));
        assert_eq!(vfs.write(file, 0, b"blocked", false), Err(EROFS));
        assert_eq!(vfs.sync_ext4(&mut disk, &mut staging), Err(EIO));
        assert_eq!(vfs.umount_ext4(root, &mut disk, &mut staging), Err(EIO));
        assert_eq!(vfs.ext4_root(), Some(root));
        assert_eq!(disk.fs_state(), 0);
        assert!(matches!(Volume::open(&mut disk), Err(EIO)));
    }
}

#[test]
#[ignore = "requires KERUBA_EXT4_VFS_TEST_SOURCE and a new KERUBA_EXT4_VFS_TEST_OUTPUT path"]
fn mke2fs_fixture_survives_vfs_writeback() {
    let source = env::var_os("KERUBA_EXT4_VFS_TEST_SOURCE").unwrap();
    let output = env::var_os("KERUBA_EXT4_VFS_TEST_OUTPUT").unwrap();
    let mut disk = Disk::new(fs::read(source).unwrap());
    let mut ram = vec![0; 8 * 1024 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    let root = mounted(&mut vfs, &mut disk);
    let hello = vfs.lookup(root, b"hello", false).unwrap();
    assert_eq!(vfs.lookup(root, b"hello-hardlink", true), Ok(hello));
    assert_eq!(vfs.lookup(root, b"hello-link", true), Ok(hello));
    assert_eq!(vfs.regular(hello), Ok(b"KERUBA-EXT4-RW\n".as_slice()));
    let suite = vfs.mkdir(root, b"host-vfs-test", 0o700, 0).unwrap();
    let file = create(&mut vfs, suite, b"file").unwrap();
    // Store attributes before the first writeback and keep them attached
    // to the same inode through data, mode, name and hard-link changes.
    vfs.setxattr(suite, b"user.dir", b"", 1).unwrap();
    vfs.setxattr(file, b"user.key", b"\0old", 1).unwrap();
    let payload = b"VFS writes ext4\n";
    let pages = [2, 4, 6, 8, 10, 12];
    for page in pages {
        let offset = (page * BLOCK_SIZE) as u64;
        assert_eq!(
            vfs.write(file, offset, payload, false),
            Ok((payload.len(), offset + payload.len() as u64))
        );
    }
    vfs.chown(file, Some(70_001), Some(70_002)).unwrap();
    vfs.link(file, suite, b"hardlink").unwrap();
    let long_links = 18;
    for suffix in 0..long_links {
        vfs.link(file, suite, &long_name(suffix)).unwrap();
    }
    vfs.release(file).unwrap();
    vfs.rename(suite, b"file", suite, b"renamed").unwrap();
    vfs.symlink(b"renamed", suite, b"symlink").unwrap();
    let link = vfs.lookup(suite, b"symlink", false).unwrap();
    assert_eq!(vfs.setxattr(link, b"user.key", b"x", 0), Err(EPERM));
    assert_eq!(vfs.getxattr(link, b"user.key", &mut []), Err(61));
    vfs.sync_ext4(&mut disk, &mut staging).unwrap();
    let alias = vfs.lookup(suite, b"hardlink", true).unwrap();
    let before = vfs.stat(file).unwrap();
    let later = Timespec {
        sec: NOW.sec + 1,
        nsec: 12,
    };
    vfs.set_now(later);
    assert_eq!(
        vfs.setxattr(alias, b"user.key", &[0xff; 69], 2),
        Err(ENOSPC)
    );
    assert_eq!(vfs.stat(file).unwrap().ctime, before.ctime);
    assert_eq!(vfs.getxattr(file, b"user.key", &mut []), Ok(4));
    vfs.setxattr(alias, b"user.key", b"\0new\xff", 2).unwrap();
    assert_eq!(vfs.stat(file).unwrap().mtime, before.mtime);
    assert_eq!(vfs.stat(file).unwrap().ctime, later);
    assert_eq!(vfs.sync_ext4(&mut disk, &mut []), Err(ENOSPC));
    assert_eq!(vfs.getxattr(file, b"user.key", &mut []), Ok(5));
    // A deleted attribute must not leak through immediate inode reuse.
    let transient = create(&mut vfs, suite, b"temp").unwrap();
    vfs.setxattr(transient, b"user.temp", b"old", 0).unwrap();
    vfs.unlink(suite, b"temp", false).unwrap();
    assert_eq!(vfs.getxattr(transient, b"user.temp", &mut []), Ok(3));
    vfs.release(transient).unwrap();
    let reused = create(&mut vfs, suite, b"temp").unwrap();
    assert_eq!(vfs.listxattr(reused, &mut []), Ok(0));
    vfs.release(reused).unwrap();
    vfs.unlink(suite, b"temp", false).unwrap();
    assert_eq!(vfs.stat(suite).unwrap().size, (2 * BLOCK_SIZE) as u64);
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    vfs.mount_ext4(root, &mut disk, true).unwrap();
    let suite = vfs.lookup(root, b"host-vfs-test", true).unwrap();
    let file = vfs.lookup(suite, b"renamed", true).unwrap();
    assert_eq!(vfs.lookup(suite, b"hardlink", true), Ok(file));
    assert_eq!(vfs.lookup(suite, b"symlink", true), Ok(file));
    assert_eq!(vfs.getxattr(suite, b"user.dir", &mut []), Ok(0));
    assert_eq!(vfs.getxattr(file, b"user.key", &mut [0; 4]), Err(ERANGE));
    let mut readback = [0; 5];
    assert_eq!(vfs.getxattr(file, b"user.key", &mut readback), Ok(5));
    assert_eq!(&readback, b"\0new\xff");
    assert_eq!(vfs.removexattr(file, b"user.key"), Err(EROFS));
    assert_eq!(vfs.stat(suite).unwrap().size, (2 * BLOCK_SIZE) as u64);
    for suffix in 0..long_links {
        assert_eq!(vfs.lookup(suite, &long_name(suffix), true), Ok(file));
    }
    let data = vfs.regular(file).unwrap();
    for page in pages {
        let offset = page * BLOCK_SIZE;
        let preceding_hole = offset - BLOCK_SIZE;
        assert_eq!(
            vfs.seek(file, 0, preceding_hole as i64, 3),
            Ok(offset as u64)
        );
        assert!(data[preceding_hole..offset].iter().all(|&byte| byte == 0));
        assert_eq!(&data[offset..offset + payload.len()], payload);
    }
    let data_and_leaf_sectors = ((pages.len() + 1) * BLOCK_SIZE / 512) as u64;
    assert_eq!(vfs.blocks(file), Ok(data_and_leaf_sectors));
    let metadata = vfs.stat(file).unwrap();
    assert_eq!(
        (metadata.uid, metadata.gid, metadata.nlink),
        (70_001, 70_002, 2 + u32::from(long_links))
    );
    vfs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)
        .unwrap()
        .write_all(&disk.bytes)
        .unwrap();
}

#[cfg(keruba_dynamic_disk)]
#[test]
fn dynamic_disk_mount_mutation_and_remount_cross_the_sixteen_bit_boundary() {
    use crate::ext4::tests::wide_namespace;
    let mut disk = wide_namespace::image();
    let mut ram = [0; 64 * 1024];
    let mut fs = Vfs::new(&mut ram);
    let root = fs.mkdir(ROOT, b"disk", 0o755, 0).unwrap();
    fs.mount_ext4_cached(root, &mut disk, false).unwrap();
    let mut cwd = [0; 16];
    let len = fs.getcwd(root, &mut cwd).unwrap();
    assert_eq!(&cwd[..len], b"/disk\0");
    let last_name = format!("f{:05}", wide_namespace::FILES - 1);
    let last = fs.lookup(root, last_name.as_bytes(), false).unwrap();
    assert!(last.index > u16::MAX as usize);
    assert!(fs.stat(last).unwrap().ino > u64::from(u16::MAX));
    let mut cookie = 2;
    let mut count = 0;
    while let Some(entry) = fs.next_dirent(root, cookie).unwrap() {
        cookie = entry.next;
        count += 1;
    }
    assert_eq!(count, wide_namespace::FILES);
    assert!(cookie > u64::from(u16::MAX));

    let run = fs.mkdir(root, b"run", 0o755, 0).unwrap();
    fs.mount_tmpfs(
        run,
        b"tmpfs",
        0,
        tmpfs::Options::parse(b"nr_inodes=70000").unwrap(),
    )
    .unwrap();
    let tmp = fs.chdir(root, b"run").unwrap();
    assert_eq!(fs.statfs(tmp).unwrap().files, 70_000);
    assert_eq!(fs.statfs(tmp).unwrap().free_files, 69_999);
    let temp = create(&mut fs, tmp, b"ram").unwrap();
    assert!(temp.generation > last.generation);
    fs.write(temp, 0, b"volatile", false).unwrap();
    fs.release(temp).unwrap();
    assert_eq!(fs.statfs(tmp).unwrap().free_files, 69_998);
    for i in 0..1200 {
        let name = format!("volatile{i}");
        let node = create(&mut fs, tmp, name.as_bytes()).unwrap();
        fs.release(node).unwrap();
    }
    assert_eq!(fs.statfs(tmp).unwrap().free_files, 68_798);
    fs.write(last, 0, b"persisted", false).unwrap();
    fs.setxattr(last, b"user.tag", b"wide", 0).unwrap();
    let tracked = fs.stat(last).unwrap().ino;
    fs.link(last, root, b"alias").unwrap();
    fs.unlink(root, last_name.as_bytes(), false).unwrap();
    assert_eq!(fs.lookup(root, b"alias", false), Ok(last));

    let mut staging = vec![[0; BLOCK_SIZE]; 512];
    assert_eq!(fs.regular(temp), Ok(&b"volatile"[..]));
    fs.umount_tmpfs(tmp).unwrap();
    assert_eq!(fs.stat(temp), Err(ENOENT));
    fs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    assert_eq!(fs.stat(last), Err(ENOENT));
    fs.mount_ext4_cached(root, &mut disk, true).unwrap();
    let alias = fs.lookup(root, b"alias", false).unwrap();
    assert_ne!(alias, last);
    assert_eq!(fs.stat(alias).unwrap().ino, tracked);
    let mut value = [0; 4];
    assert_eq!(fs.getxattr(alias, b"user.tag", &mut value), Ok(4));
    assert_eq!(&value, b"wide");
    assert!(fs.ext4_unloaded(alias));
    fs.cache_ext4_file(alias, &mut disk).unwrap();
    assert_eq!(fs.regular(alias), Ok(&b"persisted"[..]));
    assert_eq!(fs.lookup(root, last_name.as_bytes(), false), Err(ENOENT));
    fs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    fs.assert_drained();
}

#[cfg(keruba_dynamic_disk)]
#[test]
fn allocation_failure_during_import_preserves_media_and_the_covered_namespace() {
    let mut disk = image(256);
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    {
        let mut ram = [0; 4096];
        let mut fs = Vfs::new(&mut ram);
        fs.mount_ext4(ROOT, &mut disk, false).unwrap();
        for i in 0..24 {
            let name = format!("file{i:02}");
            let file = create(&mut fs, ROOT, name.as_bytes()).unwrap();
            fs.release(file).unwrap();
        }
        fs.finish_ext4(&mut disk, &mut staging).unwrap();
    }
    let writes = disk.writes.len();

    // Fail first in the mount workspace, then after importing names and
    // allocating some ordinary inodes. Neither path may mark the disk dirty.
    for count in [0, 3, 6, 9] {
        let mut ram = [0; 4096];
        let mut fs = Vfs::new(&mut ram);
        let root = fs.mkdir(ROOT, b"disk", 0o755, 0).unwrap();
        let unaffected = fs.mkdir(ROOT, b"ram", 0o755, 0).unwrap();
        let before = fs.stat(root).unwrap();
        let ordinary = fs.ordinary_inodes().count();
        let before_serial = fs.last_entry;
        dynamic::fail_after(count);
        assert_eq!(fs.mount_ext4_cached(root, &mut disk, false), Err(ENOSPC));
        assert_eq!(disk.writes.len(), writes);
        assert_eq!(disk.fs_state(), 1);
        assert_eq!(fs.ext4_root(), None);
        assert_eq!(fs.stat(root), Ok(before));
        assert_eq!(fs.lookup(root, b"file00", false), Err(ENOENT));
        assert_eq!(fs.lookup(ROOT, b"ram", false), Ok(unaffected));
        assert_eq!(fs.ordinary_inodes().count(), ordinary);
        assert_eq!(fs.last_entry, before_serial);
        fs.mount_ext4_cached(root, &mut disk, true).unwrap();
        assert!(fs.lookup(root, b"file23", false).is_ok());
        fs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    }
}

#[cfg(keruba_dynamic_disk)]
#[test]
fn detached_directories_hold_their_disk_number_until_last_release() {
    let mut disk = image(256);
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let root = mounted(&mut fs, &mut disk);
    let old = fs.mkdir(root, b"old", 0o755, 0).unwrap();
    let ino = fs.stat(old).unwrap().ino;
    let mut staging = vec![[0; BLOCK_SIZE]; 24];
    fs.sync_ext4(&mut disk, &mut staging).unwrap();
    fs.retain(old).unwrap();
    fs.unlink(root, b"old", true).unwrap();
    fs.sync_ext4(&mut disk, &mut staging).unwrap();

    let replacement = fs.mkdir(root, b"replacement", 0o755, 0).unwrap();
    assert_ne!(fs.stat(replacement).unwrap().ino, ino);
    assert_eq!(fs.stat(old).unwrap().ino, ino);
    fs.release(old).unwrap();
    let recycled = fs.mkdir(root, b"recycled", 0o755, 0).unwrap();
    assert_eq!(fs.stat(recycled).unwrap().ino, ino);
    assert_ne!(recycled, old);
    assert_eq!(fs.stat(old), Err(ENOENT));
    fs.finish_ext4(&mut disk, &mut staging).unwrap();
}

#[cfg(keruba_dynamic_disk)]
fn test_heap_bytes() -> (u64, u64) {
    (64 << 20, 64 << 20)
}

#[cfg(keruba_dynamic_disk)]
fn heap_tmpfs(fs: &mut Vfs<'_>, root: Node, options: &[u8]) -> Node {
    let covered = fs.mkdir(root, b"run", 0o755, 0).unwrap();
    fs.mount_tmpfs(
        covered,
        b"tmpfs",
        0,
        tmpfs::Options::parse(options).unwrap(),
    )
    .unwrap();
    fs.chdir(root, b"run").unwrap()
}

#[cfg(keruba_dynamic_disk)]
#[test]
fn tmpfs_heap_exceeds_the_legacy_arena_and_releases_its_bytes() {
    use crate::layout::{FILE_ARENA, PAGE};
    let mut disk = image(256);
    let mut fs = Vfs::new_disk_heap(test_heap_bytes);
    let root = mounted(&mut fs, &mut disk);
    // Cover both the 16 MiB disk arena and the 44 MiB fixed Server arena.
    let tmp = heap_tmpfs(&mut fs, root, b"size=64m");
    let empty = fs.statfs(tmp).unwrap();
    assert_eq!(empty.blocks as usize * PAGE, 64 << 20);

    let file = create(&mut fs, tmp, b"wide").unwrap();
    let block = [0xab; PAGE];
    let total = FILE_ARENA + 3 * PAGE;
    for offset in (0..total).step_by(PAGE) {
        assert_eq!(
            fs.write(file, offset as u64, &block, false),
            Ok((PAGE, (offset + PAGE) as u64))
        );
    }
    assert_eq!(fs.regular(file).unwrap().len(), total);
    assert_eq!(fs.regular(file).unwrap()[total - PAGE..], block);
    assert_eq!(fs.blocks(file), Ok((total / 512) as u64));
    let occupied = fs.statfs(tmp).unwrap();
    assert_eq!(empty.free - occupied.free, (total / PAGE) as u64);

    fs.unlink(tmp, b"wide", false).unwrap();
    assert_eq!(fs.statfs(tmp).unwrap(), occupied);
    let mut output = [0u8; 4];
    assert_eq!(
        fs.read_at(file, (total - output.len()) as u64, &mut output),
        Ok(4)
    );
    assert_eq!(output, [0xab; 4]);
    fs.release(file).unwrap();
    assert_eq!(fs.stat(file), Err(ENOENT));
    assert_eq!(fs.statfs(tmp).unwrap(), empty);
}

#[cfg(keruba_dynamic_disk)]
#[test]
fn tmpfs_heap_allocation_failure_preserves_contents_and_unwritten_state() {
    use crate::layout::PAGE;
    let mut disk = image(256);
    let mut fs = Vfs::new_disk_heap(test_heap_bytes);
    let root = mounted(&mut fs, &mut disk);
    let tmp = heap_tmpfs(&mut fs, root, b"size=32m");
    let file = create(&mut fs, tmp, b"file").unwrap();
    assert_eq!(fs.write(file, 0, b"kept", false), Ok((4, 4)));
    let before = fs.stat(file).unwrap();
    let room = fs.statfs(tmp).unwrap();
    let offset = (8i64 << 30) + PAGE as i64;
    dynamic::fail_after(2);
    assert_eq!(
        fs.fallocate_tmpfs(file, 1, offset, (2 * PAGE) as i64),
        Err(ENOSPC)
    );
    assert_eq!(fs.stat(file), Ok(before));
    assert_eq!(fs.statfs(tmp), Ok(room));
    dynamic::fail_after(0);
    assert_eq!(fs.write(file, offset as u64, b"x", false), Err(ENOSPC));
    assert_eq!(fs.regular(file), Ok(&b"kept"[..]));
    assert_eq!(fs.blocks(file), Ok(8));

    fs.fallocate_tmpfs(file, 1, offset, PAGE as i64).unwrap();
    assert_eq!(fs.stat(file).unwrap().size, 4);
    assert_eq!(fs.blocks(file), Ok(16));
    fs.truncate(file, (offset as usize + PAGE) as u64).unwrap();
    assert_eq!(fs.seek(file, 0, offset, 3), Err(ENXIO));
    let mut output = [0xab; 4];
    assert_eq!(
        fs.read_at(file, offset as u64, &mut output),
        Ok(output.len())
    );
    assert_eq!(output, [0; 4]);
    assert_eq!(
        fs.write(file, offset as u64, b"data", false),
        Ok((4, offset as u64 + 4))
    );
    assert_eq!(fs.blocks(file), Ok(16));
    assert_eq!(fs.seek(file, 0, offset, 3), Ok(offset as u64));
    assert_eq!(
        fs.read_at(file, offset as u64, &mut output),
        Ok(output.len())
    );
    assert_eq!(&output, b"data");
    fs.truncate(file, 0).unwrap();
    assert_eq!(fs.blocks(file), Ok(0));
    fs.release(file).unwrap();
}

#[cfg(keruba_dynamic_disk)]
#[test]
fn disk_heap_cache_round_trips_and_failed_fill_leaves_the_inode_unloaded() {
    let mut disk = image(256);
    let mut fs = Vfs::new_disk_heap(test_heap_bytes);
    let root = mounted(&mut fs, &mut disk);
    let file = create(&mut fs, root, b"file").unwrap();
    fs.write(file, 0, b"persistent", false).unwrap();
    fs.release(file).unwrap();
    fs.symlink(b"file", root, b"alias").unwrap();
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    fs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    fs.mount_ext4_cached(root, &mut disk, true).unwrap();
    let file = fs.lookup(root, b"alias", true).unwrap();
    assert!(fs.ext4_unloaded(file));
    assert!(!fs.ext4_fits(file, Some(crate::layout::FILE_ARENA as u64 + 1)));
    dynamic::fail_after(0);
    assert_eq!(fs.cache_ext4_file(file, &mut disk), Err(ENOSPC));
    assert!(fs.ext4_unloaded(file));
    assert_eq!(fs.regular(file), Err(ENOSPC));
    fs.cache_ext4_file(file, &mut disk).unwrap();
    assert_eq!(fs.regular(file), Ok(&b"persistent"[..]));
    assert_eq!(fs.blocks(file), Ok(8));
    fs.umount_ext4(root, &mut disk, &mut staging).unwrap();
    assert_eq!(fs.stat(file), Err(ENOENT));
}

#[cfg(keruba_dynamic_disk)]
#[test]
fn large_ext4_ranges_preserve_data_without_a_resident_heap_extent() {
    let mut disk = image(256);
    let mut fs = Vfs::new_disk_heap(test_heap_bytes);
    let root = mounted(&mut fs, &mut disk);
    let file = create(&mut fs, root, b"file").unwrap();
    fs.write(file, 0, b"head", false).unwrap();
    assert!(fs.inodes.disk_bytes_held() > 0);
    let offset = (crate::layout::FILE_ARENA + crate::layout::PAGE) as u64;
    assert!(!fs.ext4_fits(file, Some(offset + 4)));
    let mut staging = vec![[0; BLOCK_SIZE]; 32];
    assert_eq!(
        fs.write_ext4_range(file, offset, b"tail", &mut disk, &mut staging),
        Ok((4, offset + 4))
    );
    assert!(fs.ext4_unloaded(file));
    assert_eq!(fs.inodes.disk_bytes_held(), 0);
    let mut bytes = [0; 6];
    assert_eq!(fs.read_ext4_range(file, &mut disk, 0, &mut bytes), Ok(6));
    assert_eq!(&bytes, b"head\0\0");
    assert_eq!(
        fs.read_ext4_range(file, &mut disk, offset - 2, &mut bytes),
        Ok(6)
    );
    assert_eq!(&bytes, b"\0\0tail");
    fs.release(file).unwrap();
    fs.umount_ext4(root, &mut disk, &mut staging).unwrap();
}

#[cfg(keruba_dynamic_disk)]
#[test]
fn sparse_tmpfs_eight_gib_hole_charges_only_resident_pages() {
    use crate::layout::PAGE;
    let mut disk = image(256);
    let mut fs = Vfs::new_disk_heap(test_heap_bytes);
    let root = mounted(&mut fs, &mut disk);
    let tmp = heap_tmpfs(&mut fs, root, b"size=8k");
    let file = create(&mut fs, tmp, b"sparse").unwrap();
    let far = (8u64 << 30) + PAGE as u64;
    let len = far + 4;
    assert_eq!(fs.write(file, 0, b"head", false), Ok((4, 4)));
    assert!(matches!(
        fs.inodes.contents(file.index),
        HeapFile::Inline { .. }
    ));
    assert_eq!(fs.write(file, far, b"tail", false), Ok((4, len)));
    assert_eq!(fs.stat(file).unwrap().size, len);
    assert_eq!(fs.blocks(file), Ok(16));
    assert_eq!(fs.inodes.contents(file.index).resident_bytes(), 2 * PAGE);
    assert_eq!(fs.statfs(tmp).unwrap().free, 0);
    assert_eq!(fs.seek(file, 0, 0, 4), Ok(PAGE as u64));
    assert_eq!(fs.seek(file, 0, PAGE as i64, 3), Ok(far));

    let mut bytes = [0xff; 6];
    let view = fs.file_view(file).unwrap();
    assert_eq!(view.len(), len as usize);
    assert_eq!(view.read((far - 2) as usize, &mut bytes), bytes.len());
    assert_eq!(&bytes, b"\0\0tail");
    assert_eq!(
        fs.write(file, far + PAGE as u64, b"next", false),
        Err(ENOSPC)
    );
    assert_eq!(fs.stat(file).unwrap().size, len);
    assert_eq!(fs.write(file, len, b"!", false), Ok((1, len + 1)));
    assert_eq!(
        fs.write(file, PAGE as u64 - 1, b"xy", false),
        Ok((1, PAGE as u64))
    );
    let mut boundary = [0xff; 2];
    assert_eq!(
        fs.read_at(file, PAGE as u64 - 1, &mut boundary),
        Ok(boundary.len())
    );
    assert_eq!(&boundary, b"x\0");

    fs.truncate(file, far + 2).unwrap();
    fs.truncate(file, len).unwrap();
    assert_eq!(fs.read_at(file, far - 2, &mut bytes), Ok(bytes.len()));
    assert_eq!(&bytes, b"\0\0ta\0\0");
    fs.truncate(file, 4).unwrap();
    assert_eq!(fs.blocks(file), Ok(8));
    assert_eq!(fs.statfs(tmp).unwrap().free, 1);
    assert!(fs.inodes.contents(file.index).contiguous(4).is_some());
    fs.truncate(file, len).unwrap();
    assert_eq!(fs.read_at(file, far - 2, &mut bytes), Ok(bytes.len()));
    assert_eq!(bytes, [0; 6]);
    assert_eq!(fs.inodes.contents(file.index).resident_bytes(), PAGE);
    assert_eq!(fs.seek(file, 0, PAGE as i64, 3), Err(ENXIO));
    fs.unlink(tmp, b"sparse", false).unwrap();
    assert_eq!(fs.statfs(tmp).unwrap().free, 1);
    fs.release(file).unwrap();
    assert_eq!(fs.statfs(tmp).unwrap().free, 2);
}
