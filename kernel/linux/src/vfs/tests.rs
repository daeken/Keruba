use super::*;

#[test]
fn entry_identity_exhaustion_leaves_namespace_and_link_counts_intact() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    fs.last_entry = u64::MAX - 1;
    let file = create(&mut fs, ROOT, b"last", 0o755);
    let before = fs.stat(file).unwrap();
    assert_eq!(fs.link(file, ROOT, b"aliased"), Err(EOVERFLOW));
    assert_eq!(fs.mkdir(ROOT, b"new", 0o755, 0), Err(EOVERFLOW));
    assert_eq!(fs.stat(file).unwrap(), before);
    assert_eq!(fs.lookup(ROOT, b"aliased", true), Err(ENOENT));
    assert_eq!(fs.lookup(ROOT, b"new", true), Err(ENOENT));
    let name = fs.rename(ROOT, b"last", ROOT, b"moved").unwrap().unwrap();
    assert_eq!(name.bytes(), b"moved");
    fs.release(file).unwrap();
}

#[test]
fn proc_reopen_applies_open_flags_to_the_retained_inode_only() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let old = create(&mut fs, ROOT, b"entry", 0o640);
    fs.write(old, 0, b"old", false).unwrap();
    let (_, entry) = fs.lookup_named(ROOT, b"entry", true).unwrap();
    let entry = entry.unwrap();
    fs.unlink(ROOT, b"entry", false).unwrap();
    let new = create(&mut fs, ROOT, b"entry", 0o644);
    fs.write(new, 0, b"new", false).unwrap();
    let truncate = OpenOptions {
        write: true,
        truncate: true,
        ..OpenOptions::default()
    };
    for (options, error) in [
        (
            OpenOptions {
                directory: true,
                ..truncate
            },
            ENOTDIR,
        ),
        (
            OpenOptions {
                nofollow: true,
                ..truncate
            },
            ELOOP,
        ),
        (
            OpenOptions {
                create: true,
                exclusive: true,
                ..truncate
            },
            EEXIST,
        ),
    ] {
        assert_eq!(fs.reopen(&entry, options), Err(error));
    }
    assert_eq!(fs.inode(old).unwrap().refs, 1);
    assert_eq!(fs.regular(old), Ok(b"old".as_slice()));
    let path = OpenOptions {
        path_only: true,
        ..truncate
    };
    assert_eq!(fs.reopen(&entry, path), Ok(old));
    assert_eq!(fs.regular(old), Ok(b"old".as_slice()));
    fs.release(old).unwrap();
    assert_eq!(
        fs.reopen(
            &entry,
            OpenOptions {
                create: true,
                ..truncate
            }
        ),
        Ok(old)
    );
    assert_eq!(fs.stat(old).unwrap().nlink, 0);
    assert_eq!(fs.stat(old).unwrap().mode, S_IFREG | 0o640);
    assert!(fs.regular(old).unwrap().is_empty());
    assert_eq!(fs.regular(new), Ok(b"new".as_slice()));
    fs.release(old).unwrap();
    fs.release(old).unwrap();
    assert_eq!(fs.reopen(&entry, truncate), Err(ENOENT));
    fs.release(new).unwrap();
}

fn create(fs: &mut Vfs<'_>, base: Node, path: &[u8], mode: u32) -> Node {
    fs.open(
        base,
        path,
        OpenOptions {
            read: true,
            write: true,
            create: true,
            mode,
            umask: 0o022,
            ..OpenOptions::default()
        },
    )
    .unwrap()
}

fn insert(fs: &mut Vfs<'_>, path: &[u8], mode: u32, data: &[u8]) -> Result<()> {
    fs.insert_newc(NewcEntry {
        path,
        data,
        mode,
        uid: 12,
        gid: 34,
        major: if mode & S_IFMT == S_IFCHR { 5 } else { 0 },
        minor: if mode & S_IFMT == S_IFCHR { 1 } else { 0 },
    })
}

#[cfg(not(any(feature = "disk", keruba_dynamic_ram)))]
#[test]
fn initrd_quotas_distinguish_entries_from_inodes_and_recover_space() {
    let (nodes, names) = if cfg!(keruba_separate_tables) {
        (1024, 1536)
    } else {
        (128, 192)
    };
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    // Root consumes one inode and no entry. An import cannot consume a
    // synthetic proc slot, even when there is free space in the file arena.
    for i in 1..nodes {
        insert(&mut fs, format!("f{i}").as_bytes(), S_IFREG | 0o644, b"x").unwrap();
    }
    assert_eq!(insert(&mut fs, b"full", S_IFREG | 0o644, b"x"), Err(ENOSPC));
    assert_eq!(fs.lookup(ROOT, b"full", true), Err(ENOENT));
    let first = fs.lookup(ROOT, b"f1", true).unwrap();
    for i in nodes..=names {
        fs.link(first, ROOT, format!("a{i}").as_bytes()).unwrap();
    }
    let before = fs.stat(first).unwrap();
    assert_eq!(fs.link(first, ROOT, b"overflow"), Err(ENOSPC));
    assert_eq!(fs.stat(first).unwrap(), before);
    fs.unlink(ROOT, b"f2", false).unwrap();
    insert(&mut fs, b"new", S_IFREG | 0o755, b"y").unwrap();
    let last = fs.lookup(ROOT, b"new", true).unwrap();
    assert_eq!(fs.regular(last).unwrap(), b"y");
    assert_eq!(fs.regular(first).unwrap(), b"x");
}

#[test]
fn ram_statfs_counts_retained_extents_and_releases_them_after_close() {
    let mut arena = [0; 8192];
    let mut fs = Vfs::new(&mut arena);
    let empty = fs.statfs(ROOT).unwrap();
    assert_eq!(
        (empty.magic, empty.blocks, empty.free, empty.available),
        (0x0102_1994, 2, 2, 2)
    );
    #[cfg(not(keruba_dynamic_ram))]
    {
        assert_eq!(empty.files, MAX_INODES as u32);
        assert_eq!(empty.free_files, empty.files - 1);
    }
    #[cfg(keruba_dynamic_ram)]
    assert_eq!((empty.files, empty.free_files), (0, 0));
    let f = create(&mut fs, ROOT, b"held", 0o600);
    fs.write(f, 0, &[0x55; 4096], false).unwrap();
    let occupied = fs.statfs(f).unwrap();
    #[cfg(not(keruba_dynamic_ram))]
    assert_eq!(occupied.free_files, empty.free_files - 1);
    #[cfg(keruba_dynamic_ram)]
    assert_eq!((occupied.files, occupied.free_files), (0, 0));
    assert_eq!(occupied.free, 1);
    assert_eq!(occupied.free, occupied.available);
    fs.unlink(ROOT, b"held", false).unwrap();
    assert_eq!(fs.statfs(ROOT).unwrap(), occupied);
    fs.release(f).unwrap();
    assert_eq!(fs.statfs(ROOT).unwrap(), empty);
    assert_eq!(fs.statfs(f), Err(ENOENT));
}

#[test]
fn archive_entries_keep_bytes_types_and_ownership_without_requiring_parent_order() {
    let mut ram = [0xcc; 8192];
    let mut fs = Vfs::new(&mut ram);
    insert(
        &mut fs,
        b"./usr/bin/program",
        S_IFREG | 0o755,
        b"\x7fELF\x00",
    )
    .unwrap();
    insert(&mut fs, b"usr", S_IFDIR | 0o711, b"").unwrap();
    insert(&mut fs, b"init", S_IFLNK | 0o777, b"/usr/bin/program").unwrap();
    insert(&mut fs, b"dev/console", S_IFCHR | 0o600, b"").unwrap();
    let program = fs.lookup(ROOT, b"/init", true).unwrap();
    assert_eq!(fs.regular(program), Ok(b"\x7fELF\x00".as_slice()));
    let meta = fs.stat(program).unwrap();
    assert_eq!(
        (meta.mode, meta.uid, meta.gid, meta.size),
        (S_IFREG | 0o755, 12, 34, 5)
    );
    let usr = fs.lookup(ROOT, b"/usr", true).unwrap();
    assert_eq!(fs.stat(usr).unwrap().mode, S_IFDIR | 0o711);
    let console = fs.lookup(ROOT, b"/dev/console", true).unwrap();
    let meta = fs.stat(console).unwrap();
    assert_eq!((meta.mode, meta.major, meta.minor), (S_IFCHR | 0o600, 5, 1));
    assert_eq!(fs.regular(console), Err(ENXIO));
    assert_eq!(fs.seek(console, 0, 0, 0), Err(ESPIPE));
}

#[test]
fn archive_entry_names_cannot_escape_or_traverse_a_symlink() {
    let mut ram = [0; 512];
    let mut fs = Vfs::new(&mut ram);
    insert(&mut fs, b"dir", S_IFDIR | 0o755, b"").unwrap();
    insert(&mut fs, b"alias", S_IFLNK | 0o777, b"dir").unwrap();
    assert_eq!(
        insert(&mut fs, b"alias/sub", S_IFREG | 0o644, b""),
        Err(ENOTDIR)
    );
    assert_eq!(
        insert(&mut fs, b"prefix/../sub", S_IFREG | 0o644, b""),
        Err(EINVAL)
    );
    assert_eq!(fs.lookup(ROOT, b"/prefix", true), Err(ENOENT));
    assert_eq!(
        insert(&mut fs, b"/alias", S_IFREG | 0o644, b""),
        Err(EINVAL)
    );
    assert_eq!(
        insert(&mut fs, b"file/", S_IFREG | 0o644, b""),
        Err(ENOTDIR)
    );
    assert_eq!(fs.lookup(ROOT, b"/dir/sub", true), Err(ENOENT));
    assert_eq!(insert(&mut fs, b".", S_IFDIR | 0o700, b""), Ok(()));
    assert_eq!(fs.stat(ROOT).unwrap().mode, S_IFDIR | 0o700);
}

#[test]
fn traversal_handles_dirfd_relative_symlinks_and_dot_components() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let dir = fs.mkdir(ROOT, b"/dir/", 0o777, 0o022).unwrap();
    fs.mkdir(dir, b"inner", 0o777, 0).unwrap();
    let file = create(&mut fs, dir, b"inner/name", 0o666);
    fs.symlink(b"inner", dir, b"child").unwrap();
    fs.symlink(b"/dir/child/..", ROOT, b"abs").unwrap();
    assert_eq!(fs.lookup(dir, b"child/./../inner/name", true), Ok(file));
    assert_eq!(fs.lookup(dir, b"/abs/inner/name", true), Ok(file));
    assert_eq!(fs.lookup(ROOT, b"/../../dir", true), Ok(dir));
    assert_eq!(fs.lookup(dir, b"inner/name/", false), Err(ENOTDIR));
    assert_eq!(fs.lookup(file, b".", true), Err(ENOTDIR));
    assert_eq!(fs.lookup(file, b"/dir", true), Ok(dir));
    let link = fs.lookup(dir, b"child", false).unwrap();
    assert_eq!(fs.readlink(link), Ok(b"inner".as_slice()));
    fs.symlink(b"loop", dir, b"loop").unwrap();
    assert_eq!(fs.lookup(dir, b"loop", true), Err(ELOOP));
    assert_eq!(fs.stat(dir).unwrap().mode, S_IFDIR | 0o755);
}

#[test]
fn open_flags_handle_symlinks_missing_entries_and_truncation() {
    let mut ram = [0; 512];
    let mut fs = Vfs::new(&mut ram);
    fs.symlink(b"new", ROOT, b"dangling").unwrap();
    let create_exclusive = OpenOptions {
        create: true,
        exclusive: true,
        ..OpenOptions::default()
    };
    assert_eq!(fs.open(ROOT, b"dangling", create_exclusive), Err(EEXIST));
    let nofollow = OpenOptions {
        nofollow: true,
        ..OpenOptions::default()
    };
    assert_eq!(fs.open(ROOT, b"dangling", nofollow), Err(ELOOP));
    let path_only = OpenOptions {
        path_only: true,
        ..nofollow
    };
    let link = fs.open(ROOT, b"dangling", path_only).unwrap();
    assert_eq!(fs.readlink(link), Ok(b"new".as_slice()));
    fs.release(link).unwrap();
    let file = create(&mut fs, ROOT, b"dangling", 0o666);
    assert_eq!(fs.lookup(ROOT, b"new", true), Ok(file));
    fs.write(file, 0, b"something", false).unwrap();
    let options = OpenOptions {
        write: true,
        truncate: true,
        ..OpenOptions::default()
    };
    assert_eq!(fs.open(ROOT, b"new", options), Ok(file));
    assert_eq!(fs.regular(file), Ok(b"".as_slice()));
    assert_eq!(fs.stat(file).unwrap().mode, S_IFREG | 0o644);
    assert_eq!(fs.open(ROOT, b"/", options), Err(EISDIR));
    fs.release(file).unwrap();
    fs.release(file).unwrap();
    assert_eq!(fs.release(file), Err(EINVAL));
}

#[test]
fn file_offset_append_resize_and_failed_truncate_preserve_bytes() {
    let mut ram = [0xaa; 256];
    let mut fs = Vfs::new(&mut ram);
    let file = create(&mut fs, ROOT, b"file", 0o666);
    assert_eq!(fs.write(file, 3, b"abc", false), Ok((3, 6)));
    assert_eq!(fs.write(file, 0, b"def", true), Ok((3, 9)));
    assert_eq!(fs.regular(file), Ok(b"\0\0\0abcdef".as_slice()));
    assert_eq!(fs.seek(file, 2, 3, 1), Ok(5));
    assert_eq!(fs.seek(file, 0, -3, 2), Ok(6));
    assert_eq!(fs.seek(file, 0, 1, 4), Ok(9));
    assert_eq!(fs.seek(file, 0, 9, 3), Err(ENXIO));
    assert_eq!(fs.seek(file, 0, -1, 0), Err(EINVAL));
    let mut buf = [0xff; 4];
    assert_eq!(fs.read(file, 7, &mut buf), Ok(2));
    assert_eq!(buf, [b'e', b'f', 0xff, 0xff]);
    assert_eq!(fs.read(file, u64::MAX, &mut buf), Ok(0));
    assert_eq!(fs.truncate(file, 257), Err(ENOSPC));
    assert_eq!(fs.regular(file), Ok(b"\0\0\0abcdef".as_slice()));
    fs.truncate(file, 4).unwrap();
    fs.truncate(file, 6).unwrap();
    assert_eq!(fs.regular(file), Ok(b"\0\0\0a\0\0".as_slice()));
}

#[test]
fn file_extents_move_without_corrupting_other_inodes_and_reuse_freed_ram() {
    let mut ram = [0xcc; 24];
    let mut fs = Vfs::new(&mut ram);
    insert(&mut fs, b"a", S_IFREG | 0o777, b"aaa").unwrap();
    insert(&mut fs, b"b", S_IFREG | 0o777, b"bbb").unwrap();
    let a = fs.lookup(ROOT, b"a", true).unwrap();
    let b = fs.lookup(ROOT, b"b", true).unwrap();
    assert_eq!(fs.write(a, 5, b"c", false), Ok((1, 6)));
    assert_eq!(fs.regular(a), Ok(b"aaa\0\0c".as_slice()));
    assert_eq!(fs.regular(b), Ok(b"bbb".as_slice()));
    fs.unlink(ROOT, b"a", false).unwrap();
    fs.unlink(ROOT, b"b", false).unwrap();
    assert_eq!(fs.regular(a), Err(ENOENT));
    let data = [b'z'; 24];
    insert(&mut fs, b"next", S_IFREG | 0o777, &data).unwrap();
    let next = fs.lookup(ROOT, b"next", true).unwrap();
    assert_ne!(a, next);
    assert_eq!(fs.regular(next), Ok(data.as_slice()));
}

#[test]
fn hard_links_and_open_file_references_outlive_unlink() {
    let mut ram = [0; 512];
    let mut fs = Vfs::new(&mut ram);
    let node = create(&mut fs, ROOT, b"one", 0o666);
    fs.write(node, 0, b"bytes", false).unwrap();
    fs.link(node, ROOT, b"two").unwrap();
    assert_eq!(fs.lookup(ROOT, b"two", true), Ok(node));
    assert_eq!(fs.stat(node).unwrap().nlink, 2);
    fs.unlink(ROOT, b"one", false).unwrap();
    assert_eq!(fs.stat(node).unwrap().nlink, 1);
    fs.unlink(ROOT, b"two", false).unwrap();
    assert_eq!(fs.stat(node).unwrap().nlink, 0);
    assert_eq!(fs.regular(node), Ok(b"bytes".as_slice()));
    assert_eq!(fs.link(node, ROOT, b"third"), Err(ENOENT));
    fs.release(node).unwrap();
    assert_eq!(fs.stat(node), Err(ENOENT));
    let new = create(&mut fs, ROOT, b"third", 0o666);
    assert_ne!(node, new);
    assert_eq!(fs.regular(new), Ok(b"".as_slice()));
}

#[test]
fn rename_updates_directory_parents_and_replaced_file_stays_open() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let parent = fs.mkdir(ROOT, b"parent", 0o777, 0).unwrap();
    let child = fs.mkdir(parent, b"child", 0o777, 0).unwrap();
    let dest = fs.mkdir(ROOT, b"dest", 0o777, 0).unwrap();
    assert_eq!(fs.rename(ROOT, b"parent", child, b"cycle"), Err(EINVAL));
    assert_eq!(fs.unlink(ROOT, b"parent", true), Err(ENOTEMPTY));
    fs.rename(parent, b"child", dest, b"moved").unwrap();
    assert_eq!(fs.lookup(child, b"..", true), Ok(dest));
    assert_eq!(fs.stat(parent).unwrap().nlink, 2);
    assert_eq!(fs.stat(dest).unwrap().nlink, 3);
    let mut cwd = [0; 21];
    let len = fs.getcwd(child, &mut cwd).unwrap();
    assert_eq!(&cwd[..len], b"/dest/moved\0");

    let old = create(&mut fs, ROOT, b"original", 0o666);
    let new = create(&mut fs, ROOT, b"target", 0o666);
    fs.write(old, 0, b"new content", false).unwrap();
    fs.write(new, 0, b"old content", false).unwrap();
    fs.rename(ROOT, b"original", ROOT, b"target").unwrap();
    assert_eq!(fs.lookup(ROOT, b"target", true), Ok(old));
    assert_eq!(fs.lookup(ROOT, b"original", true), Err(ENOENT));
    assert_eq!(fs.regular(new), Ok(b"old content".as_slice()));
    assert_eq!(fs.stat(new).unwrap().nlink, 0);
    fs.release(new).unwrap();
    assert_eq!(fs.stat(new), Err(ENOENT));
}

#[test]
fn getcwd_and_directory_cookies_handle_renames_and_unlinked_current_directory() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let dir = fs.mkdir(ROOT, b"dir", 0o777, 0).unwrap();
    fs.mkdir(dir, b"one", 0o777, 0).unwrap();
    let two = create(&mut fs, dir, b"two", 0o644);
    fs.unlink(dir, b"one", true).unwrap();
    let dot = fs.next_dirent(dir, 0).unwrap().unwrap();
    assert_eq!((dot.name, dot.node, dot.kind), (b".".as_slice(), dir, 4));
    let dotdot = fs.next_dirent(dir, dot.next).unwrap().unwrap();
    assert_eq!((dotdot.name, dotdot.node), (b"..".as_slice(), ROOT));
    let entry = fs.next_dirent(dir, dotdot.next).unwrap().unwrap();
    assert_eq!(
        (entry.name, entry.node, entry.kind),
        (b"two".as_slice(), two, 8)
    );
    assert!(fs.next_dirent(dir, entry.next).unwrap().is_none());
    assert!(fs.next_dirent(dir, u64::MAX).unwrap().is_none());
    fs.unlink(dir, b"two", false).unwrap();
    let cwd = fs.chdir(ROOT, b"dir").unwrap();
    fs.retain(cwd).unwrap();
    fs.unlink(ROOT, b"dir", true).unwrap();
    assert_eq!(fs.getcwd(cwd, &mut [0; 30]), Err(ENOENT));
    assert_eq!(fs.mkdir(cwd, b"child", 0o755, 0), Err(ENOENT));
    fs.release(cwd).unwrap();
    assert_eq!(fs.stat(cwd), Err(ENOENT));
    assert_eq!(fs.getcwd(ROOT, &mut [0; 1]), Err(ERANGE));
}

#[test]
fn root_access_metadata_and_timestamps_follow_files_and_symlinks() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let t1 = Timespec { sec: 42, nsec: 5 };
    let t2 = Timespec { sec: 50, nsec: 6 };
    fs.set_now(t1);
    let file = create(&mut fs, ROOT, b"file", 0o600);
    assert_eq!(fs.stat(file).unwrap().mtime, t1);
    assert_eq!(fs.access(file, 7), Err(EACCES));
    assert_eq!(fs.access(file, 6), Ok(()));
    fs.chmod(file, 0o6755).unwrap();
    assert_eq!(fs.access(file, 7), Ok(()));
    fs.set_now(t2);
    fs.chown(file, Some(12), Some(34)).unwrap();
    let meta = fs.stat(file).unwrap();
    assert_eq!(
        (meta.mode, meta.uid, meta.gid, meta.ctime),
        (S_IFREG | 0o755, 12, 34, t2)
    );
    fs.set_times(file, Some(t1), Some(t2)).unwrap();
    assert_eq!(fs.stat(file).unwrap().mtime, t2);
    assert_eq!(fs.stat(file).unwrap().atime, t1);
    fs.write(file, 0, b"x", false).unwrap();
    let opts = OpenOptions {
        write: true,
        truncate: true,
        require_owner: true,
        ..OpenOptions::default()
    };
    assert_eq!(fs.open(ROOT, b"file", opts), Err(EPERM));
    let mut buf = [0u8; 1];
    assert_eq!(fs.read_with_options(file, 0, &mut buf, true), Ok(1));
    assert_eq!(&buf, b"x");
    assert_eq!(fs.stat(file).unwrap().atime, t1);
    fs.read(file, 0, &mut [0u8; 1]).unwrap();
    assert_eq!(fs.stat(file).unwrap().atime, t2);
    // Disk builds keep the namespace tables separate from the mount,
    // placement preview and page maps in Vfs.
    #[cfg(all(feature = "disk", not(keruba_dynamic_disk)))]
    {
        let attributes = core::mem::size_of_val(&*fs.disk_attrs);
        assert!(attributes <= 97 * MAX_INODES);
        let tables = core::mem::size_of_val(&*fs.inodes)
            + core::mem::size_of_val(&*fs.entries)
            + core::mem::size_of_val(&*fs.proc_names)
            + core::mem::size_of_val(&*fs.detached)
            + core::mem::size_of_val(&*fs.notifications)
            + attributes;
        #[cfg(feature = "large-root")]
        let tables = tables + core::mem::size_of_val(&*fs.directory_slots);
        assert!(tables <= tables::TABLES_BUDGET);
        #[cfg(not(feature = "server-root"))]
        assert_eq!(
            core::mem::size_of::<crate::ext4::AllocationMap>(),
            16 * 1024
        );
        if cfg!(feature = "server-root") {
            assert!(core::mem::size_of::<disk::Placements>() <= 4 * 1024 * 1024);
            assert!(core::mem::size_of::<Vfs<'static>>() <= 8 * 1024 * 1024);
        } else if cfg!(feature = "large-root") {
            assert!(core::mem::size_of::<disk::Placements>() <= 260 * 1024);
            assert!(core::mem::size_of::<Vfs<'static>>() <= 512 * 1024);
        } else {
            assert!(core::mem::size_of::<disk::Placements>() <= 37 * 1024);
            assert!(core::mem::size_of::<Vfs<'static>>() <= 96 * 1024);
        }
    }
    #[cfg(all(keruba_separate_tables, not(feature = "disk")))]
    {
        let tables = core::mem::size_of_val(&*fs.inodes)
            + core::mem::size_of_val(&*fs.entries)
            + core::mem::size_of_val(&*fs.proc_names)
            + core::mem::size_of_val(&*fs.detached);
        assert!(tables <= tables::TABLES_BUDGET);
        assert!(core::mem::size_of::<Vfs<'static>>() < 16 * 1024);
    }
    #[cfg(not(any(keruba_separate_tables, keruba_dynamic_ram)))]
    {
        // Keep the original 72 KiB RAM namespace budget. Reserve an additional
        // 56 KiB for process entries, independent of file and directory quotas.
        let views =
            core::mem::size_of_val(&fs.proc_names) + core::mem::size_of::<Inode>() * info::SLOTS;
        assert!(views <= 56 * 1024);
        let maps = core::mem::size_of::<Pages>();
        assert!(maps <= 2 * 1024);
        // Detached ancestors have their own bounded cache, one basename per
        // RAM inode. They do not occupy the slots used by live directory entries.
        let names = core::mem::size_of_val(&fs.detached);
        assert!(names <= 32 * 1024);
        assert!(core::mem::size_of::<Vfs<'static>>() - views - maps - names < 72 * 1024);
    }
}

#[test]
fn arena_truncate_releases_a_nonempty_files_tail() {
    let mut ram = [0xff; 12];
    let mut fs = Vfs::new(&mut ram);
    let file = create(&mut fs, ROOT, b"file", 0o644);
    let right = create(&mut fs, ROOT, b"right", 0o644);
    let reuse = create(&mut fs, ROOT, b"reuse", 0o644);
    assert_eq!(fs.write(file, 0, b"abcdefgh", false), Ok((8, 8)));
    assert_eq!(fs.write(right, 0, b"ijkl", false), Ok((4, 4)));
    fs.truncate(file, 3).unwrap();

    assert_eq!(fs.write(reuse, 0, b"mnopq", false), Ok((5, 5)));
    assert_eq!(fs.regular(file).unwrap(), b"abc");
    assert_eq!(fs.regular(right).unwrap(), b"ijkl");
    assert_eq!(fs.regular(reuse).unwrap(), b"mnopq");
    assert_eq!(fs.truncate(file, 4), Err(ENOSPC));
    assert_eq!(fs.regular(file).unwrap(), b"abc");

    fs.truncate(reuse, 0).unwrap();
    fs.truncate(file, 8).unwrap();
    assert_eq!(fs.regular(file).unwrap(), b"abc\0\0\0\0\0");
}

#[test]
fn gap_selection_uses_physical_order_and_prefers_the_first_largest_tie() {
    let mut ram = [0; 32];
    let mut fs = Vfs::new(&mut ram);
    #[cfg(keruba_dynamic_ram)]
    for i in 0..8 {
        insert(&mut fs, format!("f{i}").as_bytes(), S_IFREG | 0o644, b"").unwrap();
    }
    // The four holes in address order are 3, 6, 6 and 4 bytes long.
    for (index, start, capacity) in [(1, 22, 6), (3, 3, 4), (8, 13, 3)] {
        fs.set_extent(
            index,
            Extent {
                start,
                len: 1,
                capacity,
            },
        );
    }
    assert_eq!(fs.find_gap(0, None), Ok(0));
    assert_eq!(fs.find_gap(3, None), Ok(0));
    assert_eq!(fs.find_gap(4, None), Ok(7));
    assert_eq!(fs.find_gap(6, None), Ok(7));
    assert_eq!(fs.find_gap(7, None), Err(ENOSPC));
    assert_eq!(fs.gap_for(usize::MAX, None), (7, 6));
    // Ignoring a moving inode joins its two neighbours' gaps.
    assert_eq!(fs.gap_for(15, Some(8)), (7, 15));
    assert_eq!(fs.gap_for(16, Some(1)), (16, 16));
    assert_eq!(fs.growth_space(8, 6), (13, 6));
    assert_eq!(fs.growth_space(8, 20), (7, 15));
}

#[test]
fn arena_oversized_write_moves_to_the_largest_gap_and_zeroes_the_hole() {
    let mut ram = [0xff; 38];
    let mut fs = Vfs::new(&mut ram);
    for (name, data) in [
        (&b"file"[..], &b"abcd"[..]),
        (b"first", b"efgh"),
        (b"smaller", b"ijklmn"),
        (b"second", b"opqr"),
        (b"larger", b"stuvwxyz"),
        (b"last", b"unchanged!!!"),
    ] {
        insert(&mut fs, name, S_IFREG | 0o644, data).unwrap();
    }
    let file = fs.lookup(ROOT, b"file", true).unwrap();
    for name in [b"smaller".as_slice(), b"larger"] {
        fs.truncate(fs.lookup(ROOT, name, true).unwrap(), 0)
            .unwrap();
    }
    assert_eq!(fs.write(file, 5, b"ABCDEFGH", false), Ok((3, 8)));
    assert_eq!(fs.regular(file).unwrap(), b"abcd\0ABC");
    let replacement = create(&mut fs, ROOT, b"replacement", 0o644);
    assert_eq!(fs.write(replacement, 0, b"1234", false), Ok((4, 4)));
    let last = fs.lookup(ROOT, b"last", true).unwrap();
    assert_eq!(fs.regular(last).unwrap(), b"unchanged!!!");
}

#[test]
fn arena_failed_growth_does_not_move_or_change_the_file() {
    let mut ram = [0xff; 16];
    let mut fs = Vfs::new(&mut ram);
    let file = create(&mut fs, ROOT, b"file", 0o644);
    let blocker = create(&mut fs, ROOT, b"blocker", 0o644);
    fs.write(file, 0, b"old!", false).unwrap();
    fs.write(blocker, 0, b"data", false).unwrap();
    let index = fs.inode_index(file).unwrap();
    let original = fs.inodes[index].data;
    let stat = fs.stat(file).unwrap();
    fs.set_now(Timespec { sec: 5, nsec: 0 });

    // There is an eight-byte gap, but no space for a byte at offset eight.
    assert_eq!(fs.write(file, 8, b"x", false), Err(ENOSPC));
    assert_eq!(fs.truncate(file, 9), Err(ENOSPC));
    assert_eq!(fs.stat(file).unwrap(), stat);
    assert_eq!(fs.regular(file).unwrap(), b"old!");
    assert_eq!(fs.inodes[index].data.start, original.start);
    assert_eq!(fs.inodes[index].data.capacity, original.capacity);

    assert_eq!(fs.write(file, 0, b"12345678", true), Ok((4, 8)));
    assert_eq!(fs.regular(file).unwrap(), b"old!1234");
    assert_eq!(fs.write(file, 7, b"XY", false), Ok((1, 8)));
    assert_eq!(fs.regular(file).unwrap(), b"old!123X");
}

#[test]
fn sparse_pages_are_counted_across_truncate_seek_and_reclaim() {
    let mut ram = [0xff; 5 * 4096];
    let mut fs = Vfs::new(&mut ram);
    let n = create(&mut fs, ROOT, b"file", 0o644);
    fs.truncate(n, 3 * 4096 + 9).unwrap();
    assert_eq!(fs.blocks(n), Ok(0));
    assert_eq!(fs.seek(n, 0, 1, 3), Err(ENXIO));
    assert_eq!(fs.seek(n, 0, 9, 4), Ok(9));
    fs.write(n, 8191, b"\0\0", false).unwrap();
    assert_eq!(fs.blocks(n), Ok(16));
    assert_eq!(fs.seek(n, 0, 2, 3), Ok(4096));
    assert_eq!(fs.seek(n, 0, 4099, 3), Ok(4099));
    assert_eq!(fs.seek(n, 0, 4099, 4), Ok(12288));
    assert_eq!(fs.seek(n, 0, 12289, 3), Err(ENXIO));
    assert_eq!(fs.seek(n, 0, 12297, 4), Err(ENXIO));
    fs.truncate(n, 8192).unwrap();
    assert_eq!(fs.blocks(n), Ok(8));
    fs.truncate(n, 8193).unwrap();
    assert_eq!(fs.blocks(n), Ok(8));
    assert_eq!(fs.seek(n, 0, 8156, 4), Ok(8192));
    assert!(fs.regular(n).unwrap().iter().all(|&b| b == 0));
    fs.unlink(ROOT, b"file", false).unwrap();
    assert_eq!(fs.blocks(n), Ok(8));
    fs.release(n).unwrap();
    let new = create(&mut fs, ROOT, b"file", 0o644);
    fs.truncate(new, 8193).unwrap();
    assert_eq!(fs.blocks(n), Err(ENOENT));
    assert_eq!(fs.blocks(new), Ok(0));
}

#[test]
fn ram_directory_size_and_block_counts_follow_names_and_links() {
    let mut ram = [0; 8192];
    let mut fs = Vfs::new(&mut ram);
    let dir = fs.mkdir(ROOT, b"dir", 0o755, 0).unwrap();
    assert_eq!(fs.stat(dir).unwrap().size, 40);
    insert(&mut fs, b"dir/f", S_IFREG | 0o600, &[0xa5; 4097]).unwrap();
    let file = fs.lookup(dir, b"f", true).unwrap();
    assert_eq!(fs.blocks(file), Ok(16));
    fs.link(file, dir, b"hard").unwrap();
    assert_eq!(fs.stat(dir).unwrap().size, 80);
    fs.rename(dir, b"hard", ROOT, b"moved").unwrap();
    assert_eq!(fs.stat(dir).unwrap().size, 60);
    fs.symlink(&[b'a'; 127], dir, b"small").unwrap();
    fs.symlink(&[b'b'; 128], dir, b"large").unwrap();
    assert_eq!(fs.blocks(fs.lookup(dir, b"small", false).unwrap()), Ok(0));
    assert_eq!(fs.blocks(fs.lookup(dir, b"large", false).unwrap()), Ok(8));
    assert_eq!(fs.stat(dir).unwrap().size, 100);
    fs.rename(dir, b"small", dir, b"large").unwrap();
    assert_eq!(fs.stat(dir).unwrap().size, 80);
    assert_eq!(fs.blocks(dir), Ok(0));
}

#[test]
fn unnamed_file_acquires_a_first_name_only_once_and_has_a_private_proc_identity() {
    let mut ram = [0; 512];
    let mut fs = Vfs::new(&mut ram);
    let tmp = fs.mkdir(ROOT, b"tmp", 0o1777, 0).unwrap();
    let options = OpenOptions {
        write: true,
        directory: true,
        mode: 0o666,
        umask: 0o027,
        ..OpenOptions::default()
    };
    let parent = fs.stat(tmp).unwrap();
    let entry = fs.tmpfile(tmp, options).unwrap();
    let file = entry.node();
    let stat = fs.stat(file).unwrap();
    assert_eq!(stat.nlink, 0);
    assert_eq!(stat.mode, S_IFREG | 0o640);
    assert_eq!(fs.stat(tmp), Ok(parent));
    assert!(fs.next_dirent(tmp, 2).unwrap().is_none());
    fs.write(file, 0, b"draft", false).unwrap();
    assert_eq!(fs.link(file, ROOT, b"tmp"), Err(EEXIST));
    fs.link(file, ROOT, b"first").unwrap();
    fs.link(file, ROOT, b"second").unwrap();
    assert_eq!(fs.stat(file).unwrap().nlink, 2);
    let mut path = [0; 64];
    let n = fs.path_of_entry(&entry, &mut path).unwrap();
    assert_eq!(
        &path[..n],
        std::format!("/tmp/#{} (deleted)", stat.ino).as_bytes()
    );
    fs.unlink(ROOT, b"first", false).unwrap();
    fs.unlink(ROOT, b"second", false).unwrap();
    assert_eq!(fs.link(file, ROOT, b"again"), Err(ENOENT));
    assert_eq!(fs.regular(file), Ok(b"draft".as_slice()));
    fs.release(file).unwrap();
    let private = fs
        .tmpfile(
            tmp,
            OpenOptions {
                exclusive: true,
                ..options
            },
        )
        .unwrap()
        .node();
    assert_eq!(fs.link(private, ROOT, b"private"), Err(ENOENT));
    fs.release(private).unwrap();
    assert_eq!(fs.stat(private), Err(ENOENT));
    fs.assert_drained();
}

#[test]
fn exchange_moves_a_nonempty_directory_and_rejects_cycles_in_both_directions() {
    let mut ram = [0; 128];
    let mut fs = Vfs::new(&mut ram);
    let a = fs.mkdir(ROOT, b"a", 0o755, 0).unwrap();
    let b = fs.mkdir(ROOT, b"b", 0o755, 0).unwrap();
    let tree = fs.mkdir(a, b"tree", 0o755, 0).unwrap();
    let sub = fs.mkdir(tree, b"sub", 0o755, 0).unwrap();
    let file = create(&mut fs, b, b"slot", 0o644);
    assert_eq!(fs.exchange(a, b"tree", tree, b"sub"), Err(EINVAL));
    assert_eq!(fs.exchange(tree, b"sub", a, b"tree"), Err(EINVAL));
    assert_eq!(fs.exchange(a, b"tree", b, b"missing"), Err(ENOENT));
    assert_eq!(fs.exchange(a, b"tree", b, b"slot/"), Err(ENOTDIR));
    assert_eq!(fs.lookup(a, b"tree/sub", true), Ok(sub));
    assert_eq!(fs.stat(a).unwrap().nlink, 3);
    assert_eq!(fs.stat(b).unwrap().nlink, 2);
    fs.exchange(a, b"tree", b, b"slot").unwrap().unwrap();
    assert_eq!(fs.lookup(a, b"tree", true), Ok(file));
    assert_eq!(fs.lookup(b, b"slot/sub", true), Ok(sub));
    assert_eq!(fs.lookup(tree, b"..", true), Ok(b));
    assert_eq!(fs.stat(a).unwrap().nlink, 2);
    assert_eq!(fs.stat(b).unwrap().nlink, 3);
    let mut path = [0; 64];
    let end = fs.getcwd(sub, &mut path).unwrap();
    assert_eq!(&path[..end], b"/b/slot/sub\0");
    fs.release(file).unwrap();
}

#[test]
fn exchange_updates_only_the_moving_aliases_and_keeps_their_parent_pins() {
    let mut ram = [0; 128];
    let mut fs = Vfs::new(&mut ram);
    let dir = fs.mkdir(ROOT, b"dir", 0o755, 0).unwrap();
    let options = OpenOptions {
        read: true,
        create: true,
        ..OpenOptions::default()
    };
    let (a, a_entry) = fs.open_named(ROOT, b"a", options).unwrap();
    let (b, b_entry) = fs.open_named(dir, b"b", options).unwrap();
    fs.link(a, ROOT, b"alias").unwrap();
    let (alias, alias_entry) = fs
        .open_named(ROOT, b"alias", OpenOptions::default())
        .unwrap();
    let mut names = [a_entry.unwrap(), b_entry.unwrap(), alias_entry.unwrap()];
    for entry in &names {
        fs.retain(entry.parent).unwrap();
    }
    assert_eq!(fs.exchange(ROOT, b"a", ROOT, b"alias"), Ok(None));
    let moved = fs.exchange(ROOT, b"a", dir, b"b").unwrap().unwrap();
    for update in moved {
        for entry in &mut names {
            fs.follow_rename(entry, &update);
        }
    }
    for (entry, expected) in names.iter().zip([b"/dir/b".as_slice(), b"/a", b"/alias"]) {
        let mut buf = [0; 64];
        let n = fs.path_of_entry(entry, &mut buf).unwrap();
        assert_eq!(&buf[..n], expected);
        fs.release(entry.parent).unwrap();
    }
    assert_eq!(fs.lookup(ROOT, b"a", true), Ok(b));
    assert_eq!(fs.lookup(dir, b"b", true), Ok(a));
    assert_eq!(fs.stat(a).unwrap().nlink, 2);
    for node in [a, b, alias] {
        fs.release(node).unwrap();
    }
    fs.assert_drained();
}
