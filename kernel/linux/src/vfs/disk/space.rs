//! Allocation statistics for mounted filesystems. The RAM root and proc
//! are common to every profile and are handled by Vfs::statfs.
use super::*;
use crate::vfs::space::relatime;

impl Vfs<'_> {
    pub(in crate::vfs) fn mounted_stats(&self, node: Node) -> Result<Option<FsStats>> {
        if let Some(m) = self.tmpfs_for(node) {
            let (free_files, free) = self.tmpfs_capacity(m);
            // Translate mount flags to the statfs ST_* flags.
            let noatime = u64::from(m.flags & tmpfs::MS_NOATIME != 0) << 10;
            return Ok(Some(FsStats {
                magic: match m.kind {
                    tmpfs::Kind::Tmpfs | tmpfs::Kind::Devtmpfs => 0x01021994,
                    tmpfs::Kind::Sysfs => 0x62656572,
                    tmpfs::Kind::Cgroup2 => 0x63677270,
                },
                id: u64::from(m.id()),
                blocks: m.pages as FsCount,
                free: free as FsCount,
                available: free as FsCount,
                files: m.inodes as FsCount,
                free_files: free_files as FsCount,
                readonly: m.readonly(),
                flags: (m.flags & (MS_NOSUID | MS_NODEV | MS_NOEXEC)) as u64
                    | noatime
                    | relatime(m.relatime()),
            }));
        }
        if self.on_ext4(node) {
            let space = self.ext4_space().ok_or(EIO)?;
            let volume = &self.disk.as_ref().ok_or(EIO)?.volume;
            // Linux reports availability after both the superuser reserve
            // and the extent allocation reserve (2%, up to 4096 clusters).
            let reserve = space.reserved_blocks + (space.blocks / 50).min(4096);
            return Ok(Some(FsStats {
                magic: 0xef53,
                id: volume.fsid(),
                blocks: volume.data_blocks().into(),
                free: space.free_blocks.into(),
                available: space.free_blocks.saturating_sub(reserve).into(),
                files: space.inodes.into(),
                free_files: space.free_inodes.into(),
                readonly: space.readonly,
                flags: relatime(true),
            }));
        }
        Ok(None)
    }
}
