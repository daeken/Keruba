//! Backing-store ownership for file cache pages. The memory owner selects
//! pages, lends their bytes, and decides when to retire their slots.
use super::{Node, PAGE, Result, Vfs};
use crate::disk::Disk;

pub(super) trait FileBacking {
    // Acquire one pin per fresh cache page before publishing any of them.
    // Refusal leaves the inode's existing pins unchanged.
    fn retain_pages(&mut self, file: Node, fresh: usize) -> Result<()>;

    // Write an idle page back if the file has resident backing. Disk
    // pages have already passed the fallible drain.
    fn finish_resident_page(
        &mut self,
        file: Node,
        offset: usize,
        load: impl FnOnce(&mut [u8; PAGE]),
    );

    // Release one pin after the memory owner has retired the cache page.
    fn release_page(&mut self, file: Node);
}

impl FileBacking for Vfs<'_> {
    fn retain_pages(&mut self, file: Node, fresh: usize) -> Result<()> {
        self.pin_shared(file, fresh)
    }

    fn finish_resident_page(
        &mut self,
        file: Node,
        offset: usize,
        load: impl FnOnce(&mut [u8; PAGE]),
    ) {
        if !self.on_ext4(file) {
            let mut data = [0; PAGE];
            load(&mut data);
            self.writeback_shared(file, offset, &data);
        }
    }

    fn release_page(&mut self, file: Node) {
        self.unpin_shared(file);
    }
}

pub(super) trait WritebackProvider: FileBacking {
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

impl FileBacking for Ext4Writeback<'_, '_, '_> {
    fn retain_pages(&mut self, file: Node, fresh: usize) -> Result<()> {
        self.fs.retain_pages(file, fresh)
    }

    fn finish_resident_page(
        &mut self,
        file: Node,
        offset: usize,
        load: impl FnOnce(&mut [u8; PAGE]),
    ) {
        self.fs.finish_resident_page(file, offset, load);
    }

    fn release_page(&mut self, file: Node) {
        self.fs.release_page(file);
    }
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
