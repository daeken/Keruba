//! Change a mounted ext4 volume's access mode without replacing its cache.
use super::*;

impl Vfs<'_> {
    /// The kernel checks its global open descriptions while holding the same
    /// serialized operation gate as this transition.
    pub fn remount_ext4(
        &mut self,
        root: Node,
        dev: &mut dyn Device,
        staging: &mut [Block],
        readonly: bool,
        writers: bool,
    ) -> Result<()> {
        let mount = self
            .disk
            .as_mut()
            .filter(|m| m.root == root)
            .ok_or(EINVAL)?;
        if mount.failed {
            return Err(EIO);
        }
        if readonly == mount.readonly {
            return Ok(());
        }
        if readonly {
            if writers
                || self
                    .inodes
                    .iter()
                    .any(|i| i.backing.is_some() && i.metadata.nlink == 0 && i.refs != 0)
            {
                return Err(EBUSY);
            }
            return self.finish_ext4(dev, staging);
        }
        if let Err(e) = mount.volume.begin(dev) {
            mount.failed = true;
            return Err(e);
        }
        mount.readonly = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ext4::tests::image,
        fd::{Fds, FileLimit, Files, Target},
    };
    use std::vec;

    #[test]
    fn a_childs_writer_blocks_remount_until_last_close_and_reads_survive() {
        let mut disk = image(256);
        let mut ram = vec![0; 64 * 1024];
        let mut fs = Vfs::new(&mut ram);
        let mut files = Files::new();
        let mut parent = Fds::new();
        let mut staging = vec![[0; BLOCK_SIZE]; 16];
        let root = fs.mkdir(ROOT, b"mnt", 0o755, 0).unwrap();
        fs.mount_ext4(root, &mut disk, false).unwrap();
        let create = OpenOptions {
            create: true,
            write: true,
            mode: 0o600,
            ..OpenOptions::default()
        };
        let file = fs.open(root, b"file", create).unwrap();
        let writer = files
            .install(
                &mut parent,
                FileLimit::INITIAL,
                Target::File(file),
                1,
                false,
            )
            .unwrap();
        let ram_file = fs.open(ROOT, b"ram", create).unwrap();
        files
            .install(
                &mut parent,
                FileLimit::INITIAL,
                Target::File(ram_file),
                2,
                false,
            )
            .unwrap();
        let mut child = files.fork(&parent).unwrap();
        files.close(&mut parent, writer, &mut fs, |_| {}).unwrap();

        fs.write(file, 0, b"before", false).unwrap();
        let writes = disk.writes.len();
        assert!(files.has_ext4_writers(&fs));
        assert_eq!(
            fs.remount_ext4(root, &mut disk, &mut staging, true, true),
            Err(EBUSY)
        );
        assert_eq!(disk.writes.len(), writes);
        assert!(!fs.readonly_ext4(root));

        fs.retain(file).unwrap();
        let reader = files
            .install(
                &mut parent,
                FileLimit::INITIAL,
                Target::File(file),
                0,
                false,
            )
            .unwrap();
        files.close(&mut child, writer, &mut fs, |_| {}).unwrap();
        assert!(!files.has_ext4_writers(&fs));
        assert_eq!(
            fs.remount_ext4(ROOT, &mut disk, &mut staging, true, false),
            Err(EINVAL)
        );
        fs.remount_ext4(root, &mut disk, &mut staging, true, false)
            .unwrap();
        assert!(fs.readonly_ext4(root));
        assert_eq!(disk.fs_state(), 1);
        assert_eq!(fs.write(file, 0, b"refused", false), Err(30));
        assert_eq!(files.target(&parent, reader), Ok(Target::File(file)));
        let mut read = [0; 6];
        assert_eq!(fs.read(file, 0, &mut read), Ok(6));
        assert_eq!(&read, b"before");
        let writes = disk.writes.len();
        fs.remount_ext4(root, &mut disk, &mut staging, true, false)
            .unwrap();
        assert_eq!(disk.writes.len(), writes);

        fs.remount_ext4(root, &mut disk, &mut staging, false, false)
            .unwrap();
        assert!(!fs.readonly_ext4(root));
        assert_eq!(disk.fs_state(), 0);
        fs.write(file, 0, b"after!", false).unwrap();
        fs.remount_ext4(root, &mut disk, &mut staging, true, false)
            .unwrap();
        assert_eq!(fs.read(file, 0, &mut read), Ok(6));
        assert_eq!(&read, b"after!");
        assert_eq!(disk.fs_state(), 1);
    }

    #[test]
    fn an_unlinked_open_inode_blocks_the_readonly_transition() {
        let mut disk = image(256);
        let mut ram = vec![0; 64 * 1024];
        let mut fs = Vfs::new(&mut ram);
        let mut staging = vec![[0; BLOCK_SIZE]; 16];
        fs.mount_ext4(ROOT, &mut disk, false).unwrap();
        let reader = fs
            .open(
                ROOT,
                b"orphan",
                OpenOptions {
                    create: true,
                    read: true,
                    mode: 0o600,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
        fs.unlink(ROOT, b"orphan", false).unwrap();
        assert_eq!(
            fs.remount_ext4(ROOT, &mut disk, &mut staging, true, false),
            Err(EBUSY)
        );
        fs.release(reader).unwrap();
        fs.remount_ext4(ROOT, &mut disk, &mut staging, true, false)
            .unwrap();
        assert_eq!(disk.fs_state(), 1);
    }

    #[test]
    fn a_failed_begin_cannot_enable_writes() {
        let mut disk = image(256);
        let mut ram = vec![0; 64 * 1024];
        let mut fs = Vfs::new(&mut ram);
        let mut staging = vec![[0; BLOCK_SIZE]; 16];
        fs.mount_ext4(ROOT, &mut disk, true).unwrap();
        disk.fail_next_flush = true;
        assert_eq!(
            fs.remount_ext4(ROOT, &mut disk, &mut staging, false, false),
            Err(EIO)
        );
        assert!(fs.readonly_ext4(ROOT));
        assert_eq!(fs.mkdir(ROOT, b"refused", 0o755, 0), Err(30));
        assert_eq!(
            fs.remount_ext4(ROOT, &mut disk, &mut staging, false, false),
            Err(EIO)
        );
        assert_eq!(disk.fs_state(), 0);
    }
}
