//! Allocation statistics for the mounted volume, proc and the RAM arena.
use super::*;
use crate::layout::PAGE;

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
        #[cfg(feature = "disk")]
        if let Some(stats) = self.mounted_stats(node)? {
            return Ok(stats);
        }
        let cached = &self.inodes[..MAX_INODES];
        let held = self
            .resident_extent_indices()
            .take_while(|&i| i < MAX_INODES)
            .map(|i| self.inodes[i].data.capacity)
            .sum::<usize>();
        let free = ((self.ram.len() - held) / PAGE) as u32;
        Ok(FsStats {
            magic: 0x01021994,
            id: 1,
            blocks: (self.ram.len() / PAGE) as u32,
            free,
            available: free,
            files: MAX_INODES as u32,
            free_files: cached.iter().filter(|x| x.metadata.mode == 0).count() as u32,
            readonly: false,
            flags: relatime(true),
        })
    }
}

pub(super) fn relatime(active: bool) -> u64 {
    // ST_RELATIME, as reported by statfs(2), is distinct from MS_RELATIME.
    u64::from(active) << 12
}
