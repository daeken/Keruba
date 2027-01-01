//! Root-installed block inodes. The syscall layer owns device contents.
use super::*;

impl Vfs<'_> {
    /// Install a read-only block endpoint named `/dev/<name>`.
    ///
    /// The inode carries the device numbers and has no file contents.
    /// Capacity and data I/O are supplied by the block-device dispatcher.
    pub fn install_block(&mut self, name: &[u8], major: u32, minor: u32) -> Result<Node> {
        if name.is_empty()
            || name.contains(&0)
            || name.contains(&b'/')
            || matches!(name, b"." | b"..")
            || major >= 1 << 12
            || minor >= 1 << 20
        {
            return Err(EINVAL);
        }
        let name = Name::new(name)?;
        let dev = match self.child(ROOT, b"dev") {
            Some(node) => node,
            None => self.mkdir(ROOT, b"dev", 0o755, 0)?,
        };
        self.add(
            dev,
            name,
            Stat {
                mode: S_IFBLK | 0o600,
                major,
                minor,
                ..Stat::default()
            },
            &[],
        )
    }
}

impl Inode {
    pub(super) fn check_block_write(&self) -> Result<()> {
        if self.kind() == S_IFBLK {
            return Err(EROFS);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_block_endpoint_exposes_device_metadata_without_regular_bytes() {
        let mut fs = Vfs::new(&mut []);
        let node = fs.install_block(b"mmcblk0", 179, 0x102).unwrap();
        let path = b"/dev/mmcblk0";
        assert_eq!(fs.lookup(ROOT, path, false), Ok(node));
        let metadata = fs.stat(node).unwrap();
        assert_eq!(metadata.mode, S_IFBLK | 0o600);
        assert_eq!((metadata.major, metadata.minor), (179, 0x102));
        assert_eq!((metadata.size, metadata.uid, metadata.gid), (0, 0, 0));
        assert_eq!(fs.blocks(node), Ok(0));
        let dev = fs.chdir(ROOT, b"/dev").unwrap();
        let entry = fs.next_dirent(dev, 2).unwrap().unwrap();
        assert_eq!((entry.node, entry.kind), (node, (S_IFBLK >> 12) as u8));
        assert_eq!(fs.access(node, 4), Ok(()));

        let open = OpenOptions {
            read: true,
            ..OpenOptions::default()
        };
        assert_eq!(fs.open(ROOT, path, open), Ok(node));
        fs.release(node).unwrap();
        assert_eq!(
            fs.open(
                ROOT,
                path,
                OpenOptions {
                    path_only: true,
                    ..open
                }
            ),
            Ok(node)
        );
        fs.release(node).unwrap();
        assert_eq!(
            fs.open(
                ROOT,
                path,
                OpenOptions {
                    directory: true,
                    ..open
                }
            ),
            Err(ENOTDIR)
        );

        assert_eq!(fs.regular(node), Err(ENXIO));
        assert!(matches!(fs.file_view(node), Err(ENXIO)));
        assert!(matches!(fs.file_bytes(node), Err(ENXIO)));
        let mut data = [0xa5; 8];
        assert_eq!(fs.read(node, 0, &mut data), Err(ENXIO));
        assert_eq!(data, [0xa5; 8]);
        assert_eq!(fs.seek(node, 0, 0, 2), Err(ENXIO));
    }

    #[test]
    fn block_write_and_truncate_are_read_only_regardless_of_mode() {
        let mut fs = Vfs::new(&mut []);
        fs.mkdir(ROOT, b"dev", 0o755, 0).unwrap();
        let node = fs.install_block(b"nvme0n1", 259, 7).unwrap();
        fs.chmod(node, 0o666).unwrap();
        let open = OpenOptions {
            read: true,
            ..OpenOptions::default()
        };
        for options in [
            OpenOptions {
                write: true,
                ..OpenOptions::default()
            },
            OpenOptions {
                write: true,
                ..open
            },
            OpenOptions {
                truncate: true,
                ..open
            },
        ] {
            assert_eq!(fs.open(ROOT, b"/dev/nvme0n1", options), Err(EROFS));
        }
        assert_eq!(fs.access(node, 2), Err(EROFS));
        assert_eq!(fs.write(node, 0, b"bytes", false), Err(EROFS));
        assert_eq!(fs.truncate(node, 0), Err(EROFS));
        assert_eq!(fs.stat(node).unwrap().size, 0);
    }

    #[test]
    fn installation_validates_leaf_and_device_numbers_and_preserves_existing_names() {
        let mut fs = Vfs::new(&mut []);
        for name in [
            b"".as_slice(),
            b".",
            b"..",
            b"/abs",
            b"sub/leaf",
            b"null\0suffix",
        ] {
            assert_eq!(fs.install_block(name, 179, 0), Err(EINVAL));
        }
        assert_eq!(fs.install_block(b"bad", 1 << 12, 0), Err(EINVAL));
        assert_eq!(fs.install_block(b"bad", 179, 1 << 20), Err(EINVAL));
        assert_eq!(fs.install_block(&[b'x'; 256], 179, 0), Err(ENAMETOOLONG));
        assert_eq!(fs.lookup(ROOT, b"/dev", false), Err(ENOENT));

        let original = fs.install_block(b"mmcblk0", 179, 0).unwrap();
        assert_eq!(fs.install_block(b"mmcblk0", 179, 1), Err(EEXIST));
        assert_eq!(fs.stat(original).unwrap().minor, 0);
        assert_eq!(
            fs.insert_newc(NewcEntry {
                path: b"dev/from-archive",
                data: &[],
                mode: S_IFBLK | 0o600,
                uid: 0,
                gid: 0,
                major: 179,
                minor: 2,
            }),
            Err(EINVAL)
        );
    }

    #[test]
    fn installation_does_not_follow_a_symlink_in_place_of_dev() {
        let mut ram = [0; 64];
        let mut fs = Vfs::new(&mut ram);
        let directory = fs.mkdir(ROOT, b"other", 0o755, 0).unwrap();
        fs.symlink(b"other", ROOT, b"dev").unwrap();
        assert_eq!(fs.install_block(b"mmcblk0", 179, 0), Err(ENOTDIR));
        assert_eq!(fs.lookup(directory, b"mmcblk0", false), Err(ENOENT));
    }
}
