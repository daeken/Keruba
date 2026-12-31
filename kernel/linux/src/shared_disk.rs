//! Live aliases of ext4 files use the disk's range path. The frames are
//! authoritative until writeback, so ordinary reads overlay them and
//! ordinary writes update just the accepted prefix in every alias.
use super::{Mapping, Memory, Node, PAGE, Range, Result, SLOTS, Space, Vfs};
use crate::disk::Disk;

impl Memory {
    pub(crate) fn map_shared_disk(
        &mut self,
        s: &mut Space,
        fs: &mut Vfs<'_>,
        disk: &mut Disk<'_>,
        map: Mapping,
    ) -> Result<()> {
        let node = map.node;
        let base = map.offset;
        let size = usize::try_from(fs.stat(node)?.size).map_err(|_| 75)?;
        let plan = self.check_aliases(s, &map, size)?;
        let stop = base + map.range.len();
        let count = map.range.len() / PAGE;
        if count > disk.staging.len() {
            return Err(12);
        }
        let ready =
            fs.stage_shared_ext4(node, base..stop, map.writable, disk.media, disk.staging)?;

        // Stage every fallible read before MAP_FIXED can withdraw a leaf.
        // Existing aliases must keep their current (possibly dirty) data.
        let staged = &mut disk.staging[..count];
        if !ready {
            let mut cursor = 0;
            while cursor < count {
                if plan.at(cursor).is_some() {
                    cursor += 1;
                    continue;
                }
                let start = cursor;
                while cursor < count && plan.at(cursor).is_none() {
                    cursor += 1;
                }
                let off = base + start * PAGE;
                let run = staged[start..cursor].as_flattened_mut();
                let n = run.len().min(size - off);
                if fs.read_ext4_range(node, disk.media, off as u64, &mut run[..n])? != n {
                    return Err(5);
                }
                run[n..].fill(0);
            }
        }
        fs.pin_shared(node, plan.missing)?;
        self.install_aliases(s, map, &plan, |off, dst| {
            dst.copy_from_slice(&staged[(off - base) / PAGE]);
        });
        Ok(())
    }

    pub(crate) fn overlay_disk_pages(
        &self,
        fs: &Vfs<'_>,
        node: Node,
        offset: usize,
        bytes: &mut [u8],
    ) {
        if bytes.is_empty() || !fs.has_shared_pages(node) || !fs.on_ext4(node) {
            return;
        }
        let mut data = [0; PAGE];
        for (slot, page) in self.shared.pages.iter().enumerate() {
            if page.node != Some(node) {
                continue;
            }
            let start = offset.max(page.offset);
            let end = (offset + bytes.len()).min(page.offset + PAGE);
            if start < end {
                self.mmu.load_cache(slot, &mut data);
                bytes[start - offset..end - offset]
                    .copy_from_slice(&data[start - page.offset..end - page.offset]);
            }
        }
    }

    pub(super) fn patch_disk_pages(
        &mut self,
        node: Node,
        range: Range<usize>,
        bytes: Option<&[u8]>,
    ) {
        for (slot, page) in self.shared.pages.iter().enumerate() {
            if page.node != Some(node) {
                continue;
            }
            let start = range.start.max(page.offset);
            let end = range.end.min(page.offset + PAGE);
            if start < end {
                const ZERO: [u8; PAGE] = [0; PAGE];
                let data = match bytes {
                    Some(data) => &data[start - range.start..end - range.start],
                    None => &ZERO[..end - start],
                };
                self.mmu.store_cache(slot, start - page.offset, data);
            }
        }
    }

    pub(crate) fn update_after_write(
        &mut self,
        fs: &Vfs<'_>,
        node: Node,
        previous: usize,
        end: usize,
        accepted: &[u8],
    ) {
        let begin = end - accepted.len();
        if fs.on_ext4(node) {
            if previous < begin {
                self.patch_disk_pages(node, previous..begin, None);
            }
            self.patch_disk_pages(node, begin..end, Some(accepted));
        } else {
            self.update_shared(fs, node, begin.min(previous)..end);
        }
    }

    fn drain_matching(
        &self,
        fs: &mut Vfs<'_>,
        disk: &mut Disk<'_>,
        include: impl Fn(usize, Node) -> bool,
    ) -> Result<()> {
        if self.shared.used == 0 {
            return Ok(());
        }
        let pages = &self.shared.pages;
        // Submit each inode once. The VFS compares the selected pages
        // with the disk and stages changed bytes in a single transaction.
        let mut done = [false; SLOTS];
        for (slot, page) in pages.iter().enumerate() {
            let Some(node) = page.node else { continue };
            // Never-writable pages cannot contain user changes. No
            // transaction or readback is needed for a read-only scan.
            if done[slot] || !page.user_writable || !include(slot, node) || !fs.on_ext4(node) {
                continue;
            }
            let selected = pages.iter().enumerate().filter_map(|(i, p)| {
                if p.node == Some(node) && p.user_writable && include(i, node) {
                    done[i] = true;
                    Some((p.offset, i))
                } else {
                    None
                }
            });
            fs.writeback_shared_ext4(
                node,
                selected,
                |i, data| self.mmu.load_cache(i, data),
                disk.media,
                disk.staging,
            )?;
        }
        Ok(())
    }

    pub(super) fn drain_unmapped(&self, fs: &mut Vfs<'_>, disk: &mut Disk<'_>) -> Result<()> {
        self.drain_matching(fs, disk, |i, _| self.shared.pages[i].users == 0)
    }

    pub(crate) fn sync_disk_pages(
        &self,
        fs: &mut Vfs<'_>,
        disk: &mut Disk<'_>,
        file: Option<Node>,
    ) -> Result<()> {
        self.drain_matching(fs, disk, |_, n| file.is_none_or(|f| f == n))
    }

    pub(crate) fn sync_disk_range(
        &self,
        fs: &mut Vfs<'_>,
        disk: &mut Disk<'_>,
        s: &Space,
        range: Range<usize>,
    ) -> Result<()> {
        let mut selected = [false; SLOTS];
        for va in range.step_by(PAGE) {
            if let Some(entry) = self.alias(s, va)
                && entry.text_index().is_none()
            {
                selected[entry.index()] = true;
            }
        }
        self.drain_matching(fs, disk, |i, _| selected[i])
    }
}
