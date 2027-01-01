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
                blocks: m.pages as u32,
                free: free as u32,
                available: free as u32,
                #[cfg(keruba_dynamic_disk)]
                files: if m.inodes == usize::MAX {
                    0
                } else {
                    u32::try_from(m.inodes).unwrap_or(u32::MAX)
                },
                #[cfg(not(keruba_dynamic_disk))]
                files: m.inodes as u32,
                free_files: u32::try_from(free_files).unwrap_or(u32::MAX),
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
                blocks: volume.data_blocks(),
                free: space.free_blocks,
                available: space.free_blocks.saturating_sub(reserve),
                files: space.inodes,
                free_files: space.free_inodes,
                readonly: space.readonly,
                flags: relatime(true),
            }));
        }
        Ok(None)
    }
}
