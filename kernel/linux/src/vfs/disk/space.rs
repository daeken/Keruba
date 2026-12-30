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
}

impl Vfs<'_> {
    pub fn statfs(&self, node: Node) -> Result<FsStats> {
        self.inode(node)?;
        if self.in_proc(node) {
            return Ok(FsStats {
                magic: 0x9fa0,
                readonly: true,
                ..FsStats::default()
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
            });
        }
        let cached = &self.inodes[..MAX_INODES];
        let held = cached.iter().map(|i| i.data.capacity).sum::<usize>();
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
        })
    }
}
