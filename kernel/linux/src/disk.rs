//! The single serialized owner of a block volume. Only the transport has
//! DMA access, through fixed private bounce buffers.
use keruba_linux::{
    ext4::{BLOCK_SIZE, Block, Device},
    vfs::{Node, Result, Vfs},
};

#[cfg(keruba_shared)]
#[path = "disk_cache.rs"]
pub(crate) mod cache;

pub(crate) trait Media: Device {
    #[cfg(keruba_shared)]
    fn ready(&mut self) -> Result<()>;
    fn readonly(&self) -> bool;
    fn stop(&mut self) -> Result<()>;
    fn timeout(&self) -> Option<crate::virtio::BlockTimeout>;
}

#[cfg(not(test))]
impl Device for crate::virtio::Block {
    fn blocks(&self) -> u64 {
        self.sectors() / (BLOCK_SIZE as u64 / 512)
    }
    fn read(&mut self, block: u32, dst: &mut Block) -> Result<()> {
        self.read(u64::from(block) * (BLOCK_SIZE as u64 / 512), dst)
    }
    #[cfg(feature = "server-root")]
    fn read_blocks(&mut self, first: u32, dst: &mut [Block]) -> Result<()> {
        self.read(
            u64::from(first) * (BLOCK_SIZE as u64 / 512),
            dst.as_flattened_mut(),
        )
    }
    fn write(&mut self, block: u32, src: &Block) -> Result<()> {
        self.write(u64::from(block) * (BLOCK_SIZE as u64 / 512), src)
    }
    #[cfg(feature = "server-root")]
    fn write_blocks(&mut self, first: u32, src: &[Block]) -> Result<()> {
        self.write(
            u64::from(first) * (BLOCK_SIZE as u64 / 512),
            src.as_flattened(),
        )
    }
    fn flush(&mut self) -> Result<()> {
        self.flush()
    }
}

#[cfg(not(test))]
impl Media for crate::virtio::Block {
    #[cfg(keruba_shared)]
    fn ready(&mut self) -> Result<()> {
        self.check_ready()
    }
    fn readonly(&self) -> bool {
        self.is_read_only()
    }
    fn stop(&mut self) -> Result<()> {
        self.stop();
        Ok(())
    }
    fn timeout(&self) -> Option<crate::virtio::BlockTimeout> {
        self.timeout()
    }
}

pub(crate) struct Disk<'a> {
    pub media: &'a mut dyn Media,
    pub staging: &'a mut [Block],
}

impl Disk<'_> {
    pub(crate) fn mount(&mut self, fs: &mut Vfs<'_>, root: Node, readonly: bool) -> Result<()> {
        if !readonly && self.media.readonly() {
            return Err(30);
        }
        fs.mount_ext4_cached(root, self.media, readonly)
    }

    /// Reclaimable dirty contents must reach disk before cache eviction.
    pub(crate) fn make_room(
        &mut self,
        fs: &mut Vfs<'_>,
        node: Node,
        offset: Option<u64>,
        bytes: usize,
    ) -> Result<()> {
        if fs.cache_writeback_needed(node, offset, bytes) {
            self.sync(fs)?;
        }
        Ok(())
    }

    pub(crate) fn cache(&mut self, fs: &mut Vfs<'_>, node: Node) -> Result<()> {
        self.make_room(fs, node, None, 0)?;
        fs.cache_ext4_file(node, self.media)
    }

    pub(crate) fn truncate(&mut self, fs: &mut Vfs<'_>, node: Node, len: u64) -> Result<()> {
        if len != 0 {
            if fs.ext4_unloaded(node) || !fs.ext4_fits(node, Some(len)) {
                return fs.truncate_ext4_range(node, len, self.media, self.staging);
            }
            self.make_room(fs, node, Some(len), 0)?;
        }
        fs.truncate(node, len)
    }

    pub(crate) fn write(
        &mut self,
        fs: &mut Vfs<'_>,
        node: Node,
        off: u64,
        data: &[u8],
        append: bool,
    ) -> Result<(usize, u64)> {
        let pos = if append { fs.stat(node)?.size } else { off };
        let end = pos.saturating_add(data.len() as u64);
        if fs.ext4_unloaded(node) || !fs.ext4_fits(node, Some(end)) {
            return fs.write_ext4_range(node, pos, data, self.media, self.staging);
        }
        self.make_room(fs, node, Some(pos), data.len())?;
        fs.write(node, pos, data, false)
    }

    pub(crate) fn sync(&mut self, fs: &mut Vfs<'_>) -> Result<()> {
        fs.sync_ext4(self.media, self.staging)
    }

    pub(crate) fn remount(
        &mut self,
        fs: &mut Vfs<'_>,
        root: Node,
        readonly: bool,
        writers: bool,
    ) -> Result<()> {
        if fs.ext4_root() != Some(root) {
            return Err(22); // EINVAL
        }
        if !readonly && self.media.readonly() {
            return Err(13); // EACCES
        }
        fs.remount_ext4(root, self.media, self.staging, readonly, writers)
    }

    pub(crate) fn umount(&mut self, fs: &mut Vfs<'_>, root: Node) -> Result<()> {
        fs.umount_ext4(root, self.media, self.staging)
    }

    /// Print only after submission is disabled. A failed mount, an
    /// unmounted volume or a later cleanup error can hide the first error.
    pub(crate) fn stop(&mut self, uart: &crate::Uart) -> Result<()> {
        let stopped = self.media.stop();
        if let Some(timeout) = self.media.timeout() {
            uart.write_args(format_args!("{timeout}\n"));
            return Err(110); // ETIMEDOUT
        }
        stopped
    }

    pub(crate) fn shutdown(&mut self, fs: &mut Vfs<'_>, uart: &crate::Uart) -> Result<()> {
        let result = fs.finish_ext4(self.media, self.staging);
        result.and(self.stop(uart))
    }
}
