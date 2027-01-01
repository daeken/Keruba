//! Allocation statistics for the mounted volume, proc and the RAM arena.
use super::*;
use crate::layout::PAGE;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FsStats {
    pub magic: u32,
    pub id: u64,
    pub blocks: FsCount,
    pub free: FsCount,
    pub available: FsCount,
    pub files: FsCount,
    pub free_files: FsCount,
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
        #[cfg(keruba_dynamic_ram)]
        if let Some(memory) = self.heap_memory {
            let (total, free) = memory();
            let blocks = |bytes| bytes / PAGE as u64;
            return Ok(FsStats {
                magic: 0x01021994,
                id: 1,
                blocks: blocks(total),
                free: blocks(free.min(total)),
                available: blocks(free.min(total)),
                flags: relatime(true),
                ..FsStats::default()
            });
        }
        #[cfg(keruba_dynamic_ram)]
        let (held, files, free_files) = (self.inodes.bytes_held(), 0, 0);
        #[cfg(not(keruba_dynamic_ram))]
        let (held, files, free_files) = {
            let held = self
                .resident_extent_indices()
                .take_while(|&i| i < MAX_INODES)
                .map(|i| self.inodes[i].data.capacity)
                .sum::<usize>();
            let free = self.inodes[..MAX_INODES]
                .iter()
                .filter(|x| x.metadata.mode == 0)
                .count();
            (held, MAX_INODES as FsCount, free as FsCount)
        };
        let free = ((self.ram.len() - held) / PAGE) as FsCount;
        Ok(FsStats {
            magic: 0x01021994,
            id: 1,
            blocks: (self.ram.len() / PAGE) as FsCount,
            free,
            available: free,
            files,
            free_files,
            readonly: false,
            flags: relatime(true),
        })
    }
}

pub(super) fn relatime(active: bool) -> u64 {
    // ST_RELATIME, as reported by statfs(2), is distinct from MS_RELATIME.
    u64::from(active) << 12
}
