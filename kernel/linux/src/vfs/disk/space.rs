//! Allocation statistics for the mounted volume, proc and the RAM arena.
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FsStats {
    pub magic: u32,
    pub id: u64,
    pub blocks: u32,
    pub free: u32,
    pub available: u32,
    pub files: u32,
    pub free_files: u32,
    pub readonly: bool,
    pub flags: u64,
}

impl Vfs<'_> {
    pub fn statfs(&self, node: Node) -> Result<FsStats> {
        self.inode(node)?;
        if self.in_proc(node) {
            return Ok(FsStats {
                magic: 0x9fa0,
                readonly: self.proc_readonly(),
                flags: (self.proc_flags & !MS_RDONLY) as u64,
                ..FsStats::default()
            });
        }
        if let Some(m) = self.tmpfs_for(node) {
            let (free_files, free) = self.tmpfs_capacity(m);
            // Translate mount flags to the statfs ST_* flags.
            let noatime = u64::from(m.flags & tmpfs::MS_NOATIME != 0) << 10;
            return Ok(FsStats {
                magic: match m.kind {
                    tmpfs::Kind::Tmpfs | tmpfs::Kind::Devtmpfs => 0x01021994,
                    tmpfs::Kind::Sysfs => 0x62656572,
                    tmpfs::Kind::Cgroup2 => 0x63677270,
                },
                id: u64::from(m.id()),
                blocks: m.pages as u32,
                free: free as u32,
                available: free as u32,
                files: m.inodes as u32,
                free_files: free_files as u32,
                readonly: m.readonly(),
                flags: (m.flags & (MS_NOSUID | MS_NODEV | MS_NOEXEC)) as u64
                    | noatime
                    | relatime(m.relatime()),
            });
        }
        if self.on_ext4(node) {
            let space = self.ext4_space().ok_or(EIO)?;
            let volume = &self.disk.as_ref().ok_or(EIO)?.volume;
            // Linux reports availability after both the superuser reserve
            // and the extent allocation reserve (2%, up to 4096 clusters).
            let reserve = space.reserved_blocks + (space.blocks / 50).min(4096);
            return Ok(FsStats {
                magic: 0xef53,
                id: volume.fsid(),
                blocks: volume.data_blocks(),
                free: space.free_blocks,
                available: space.free_blocks.saturating_sub(reserve),
                files: space.inodes,
                free_files: space.free_inodes,
                readonly: space.readonly,
                flags: relatime(true),
            });
        }
        let cached = &self.inodes[..MAX_INODES];
        let held = self
            .resident_extent_indices()
            .take_while(|&i| i < MAX_INODES)
            .map(|i| self.inodes[i].data.capacity)
            .sum::<usize>();
        let free = ((self.ram.len() - held) / BLOCK_SIZE) as u32;
        Ok(FsStats {
            magic: 0x01021994,
            id: 1,
            blocks: (self.ram.len() / BLOCK_SIZE) as u32,
            free,
            available: free,
            files: MAX_INODES as u32,
            free_files: cached.iter().filter(|x| x.metadata.mode == 0).count() as u32,
            readonly: false,
            flags: relatime(true),
        })
    }
}

fn relatime(active: bool) -> u64 {
    // ST_RELATIME, as reported by statfs(2), is distinct from MS_RELATIME.
    u64::from(active) << 12
}
