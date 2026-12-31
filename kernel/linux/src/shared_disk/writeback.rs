//! Synchronous writeback for one pinned inode. The memory owner selects
//! pages, lends their bytes, and decides when to retire their slots.
use super::{Disk, Node, PAGE, Result, Vfs};

pub(super) trait WritebackProvider {
    fn handles(&self, file: Node) -> bool;

    // A page identifies a file offset and an opaque key for reading its
    // bytes. Both borrows are for this call. The provider owns validation
    // of the pinned inode and completion under its backing store policy.
    // Success accounts for all selected offsets. An error may follow
    // earlier commits for other inodes and must keep this batch retryable
    // or leave a terminal error for the device owner to report.
    fn write_pages(
        &mut self,
        file: Node,
        pages: impl Iterator<Item = (usize, usize)>,
        load: impl FnMut(usize, &mut [u8; PAGE]),
    ) -> Result<()>;
}

pub(super) struct Ext4Writeback<'a, 'fs, 'disk> {
    pub(super) fs: &'a mut Vfs<'fs>,
    pub(super) disk: &'a mut Disk<'disk>,
}

impl WritebackProvider for Ext4Writeback<'_, '_, '_> {
    fn handles(&self, file: Node) -> bool {
        self.fs.on_ext4(file)
    }

    fn write_pages(
        &mut self,
        file: Node,
        pages: impl Iterator<Item = (usize, usize)>,
        load: impl FnMut(usize, &mut [u8; PAGE]),
    ) -> Result<()> {
        self.fs
            .writeback_shared_ext4(file, pages, load, self.disk.media, self.disk.staging)
    }
}
