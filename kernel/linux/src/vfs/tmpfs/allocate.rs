use super::*;

const EFBIG: i32 = 27;
const KEEP_SIZE: u32 = 1;

impl Vfs<'_> {
    pub fn fallocate_tmpfs(&mut self, node: Node, mode: u32, offset: i64, len: i64) -> Result<()> {
        if offset < 0 || len <= 0 {
            return Err(EINVAL);
        }
        if mode & !KEEP_SIZE != 0 {
            return Err(EOPNOTSUPP);
        }
        let end = offset.checked_add(len).ok_or(EFBIG)?;
        if !self
            .tmpfs_for(node)
            .is_some_and(|mount| matches!(mount.kind, Kind::Tmpfs | Kind::Devtmpfs))
        {
            return Err(EOPNOTSUPP);
        }
        self.writable(node)?;
        let index = self.inode_index(node)?;
        check_regular(&self.inodes[index])?;
        let end = usize::try_from(end).map_err(|_| ENOSPC)?;
        #[cfg(keruba_dynamic_disk)]
        if self.sparse_heap(index) {
            let page_limit = self.sparse_page_limit(index);
            self.inodes
                .contents_mut(index)
                .reserve_range(offset as usize, end, page_limit)?;
            let old_len = self.inodes[index].data.len;
            let len = if mode & KEEP_SIZE == 0 {
                old_len.max(end)
            } else {
                old_len
            };
            self.set_len(index, len);
            self.notify_file(node, inotify::MODIFY, None);
            return Ok(());
        }
        if end > self.data_length_limit(index) {
            return Err(ENOSPC);
        }

        // File bytes occupy one contiguous span. The page map distinguishes
        // unwritten reservations from writes.
        let capacity = end.next_multiple_of(PAGE);
        self.grow_extent(index, capacity, capacity)?;
        let extent = self.inodes[index].data;
        let file_len = if mode & KEEP_SIZE == 0 {
            extent.len.max(end)
        } else {
            extent.len
        };
        self.extent_bytes_mut(index)[extent.len..file_len].fill(0);
        self.set_len(index, file_len);
        self.pages.reserve(index, offset as usize, end);
        self.notify_file(node, inotify::MODIFY, None);
        Ok(())
    }
}

#[cfg(all(test, feature = "large-root"))]
mod tests {
    use super::*;

    fn fixture(ram: &mut [u8]) -> (Vfs<'_>, Node, Node) {
        let mut fs = Vfs::new(ram);
        let covered = fs.mkdir(ROOT, b"run", 0o755, 0).unwrap();
        fs.mount_tmpfs(covered, b"tmpfs", 0, Options::parse(b"size=12K").unwrap())
            .unwrap();
        let mount = fs.lookup(ROOT, b"run", true).unwrap();
        let file = fs
            .open(
                mount,
                b"seqnum",
                OpenOptions {
                    create: true,
                    write: true,
                    mode: 0o600,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
        (fs, mount, file)
    }

    #[test]
    fn allocation_grows_eof_and_counts_unwritten_pages() {
        let mut ram = [0; 8 * PAGE];
        let (mut fs, mount, file) = fixture(&mut ram);
        fs.write(file, 0, b"abc", false).unwrap();
        fs.fallocate_tmpfs(file, 0, 0, 2).unwrap();
        assert_eq!(fs.regular(file).unwrap(), b"abc");
        fs.fallocate_tmpfs(file, 0, PAGE as i64 + 2, PAGE as i64)
            .unwrap();
        assert_eq!(fs.stat(file).unwrap().size, (2 * PAGE + 2) as u64);
        assert_eq!(fs.blocks(file), Ok(3 * PAGE as u64 / 512));
        assert_eq!(fs.statfs(mount).unwrap().available, 0);
        assert_eq!(&fs.regular(file).unwrap()[..3], b"abc");
        assert!(fs.regular(file).unwrap()[3..].iter().all(|&b| b == 0));
        assert_eq!(fs.seek(file, 0, PAGE as i64, 3), Err(ENXIO));
        assert_eq!(fs.seek(file, 0, 0, 4), Ok(PAGE as u64));
        fs.write(file, (2 * PAGE) as u64, b"z", false).unwrap();
        assert_eq!(fs.blocks(file), Ok(3 * PAGE as u64 / 512));
        assert_eq!(fs.seek(file, 0, PAGE as i64, 3), Ok((2 * PAGE) as u64));
        assert_eq!(
            fs.fallocate_tmpfs(file, 0, (3 * PAGE) as i64, 1),
            Err(ENOSPC)
        );
        assert_eq!(fs.stat(file).unwrap().size, (2 * PAGE + 2) as u64);
        assert_eq!(fs.regular(file).unwrap()[2 * PAGE], b'z');
    }

    #[test]
    fn keep_size_reserves_ahead_without_extending_and_truncation_releases_it() {
        let mut ram = [0; 6 * PAGE];
        let (mut fs, mount, file) = fixture(&mut ram);
        fs.write(file, 0, b"abc", false).unwrap();
        fs.fallocate_tmpfs(file, KEEP_SIZE, (2 * PAGE) as i64, 1)
            .unwrap();
        assert_eq!(fs.regular(file).unwrap(), b"abc");
        assert_eq!(fs.stat(file).unwrap().size, 3);
        assert_eq!(fs.blocks(file), Ok(2 * PAGE as u64 / 512));
        assert_eq!(fs.statfs(mount).unwrap().available, 0);
        fs.write(file, 1, b"Z", false).unwrap();
        assert_eq!(fs.blocks(file), Ok(2 * PAGE as u64 / 512));
        fs.truncate(file, (2 * PAGE + 1) as u64).unwrap();
        assert_eq!(fs.regular(file).unwrap()[2 * PAGE], 0);
        assert_eq!(fs.seek(file, 0, PAGE as i64, 3), Err(ENXIO));
        fs.truncate(file, 3).unwrap();
        assert_eq!(fs.statfs(mount).unwrap().available, 2);
        assert_eq!(fs.regular(file).unwrap(), b"aZc");
        assert_eq!(fs.blocks(file), Ok(PAGE as u64 / 512));
        fs.fallocate_tmpfs(file, KEEP_SIZE, (2 * PAGE) as i64, 1)
            .unwrap();
        fs.truncate(file, 3).unwrap();
        assert_eq!(fs.statfs(mount).unwrap().available, 2);
    }

    #[test]
    fn invalid_allocations_leave_size_and_quota_unchanged() {
        let mut ram = [0; 6 * PAGE];
        let (mut fs, mount, file) = fixture(&mut ram);
        assert_eq!(fs.fallocate_tmpfs(file, 3, 0, 1), Err(EOPNOTSUPP));
        assert_eq!(fs.fallocate_tmpfs(file, 0, -1, 1), Err(EINVAL));
        assert_eq!(fs.fallocate_tmpfs(file, 0, 0, 0), Err(EINVAL));
        assert_eq!(fs.fallocate_tmpfs(file, 0, i64::MAX, 1), Err(EFBIG));
        fs.set_tmpfs_flags(mount, MS_RDONLY, 0).unwrap();
        assert_eq!(fs.fallocate_tmpfs(file, 0, 0, 24), Err(30));
        assert_eq!(fs.stat(file).unwrap().size, 0);
        assert_eq!(fs.blocks(file), Ok(0));
        assert_eq!(fs.statfs(mount).unwrap().available, 3);
    }

    #[test]
    fn separate_mounts_compete_for_the_same_ram_arena() {
        let mut ram = [0; 4 * PAGE];
        let (mut fs, _, first) = fixture(&mut ram);
        let covered = fs.mkdir(ROOT, b"other", 0o755, 0).unwrap();
        fs.mount_tmpfs(covered, b"tmpfs", 0, Options::parse(b"size=12K").unwrap())
            .unwrap();
        let mount = fs.lookup(ROOT, b"other", true).unwrap();
        let second = fs
            .open(
                mount,
                b"second",
                OpenOptions {
                    create: true,
                    write: true,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
        let len = (3 * PAGE) as i64;
        fs.fallocate_tmpfs(first, KEEP_SIZE, 0, len).unwrap();
        assert_eq!(fs.fallocate_tmpfs(second, 0, 0, len), Err(ENOSPC));
        assert_eq!(fs.blocks(second), Ok(0));
        assert_eq!(fs.regular(second).unwrap(), b"");
        fs.truncate(first, 0).unwrap();
        assert_eq!(fs.fallocate_tmpfs(second, 0, 0, len), Ok(()));
        assert_eq!(fs.stat(second).unwrap().size, len as u64);
    }
}
