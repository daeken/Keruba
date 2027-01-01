//! Live aliases of ext4 files use the disk's range path. The frames are
//! authoritative until writeback, so ordinary reads overlay them and
//! ordinary writes update just the accepted prefix in every alias.
use super::{AliasPlan, Backing, Mapping, Memory, Node, PAGE, Range, Result, SLOTS, Space, Vfs};
use crate::disk::Disk;

use super::writeback::{Ext4Writeback, FileBacking, WritebackProvider};

#[cfg(test)]
#[path = "shared_disk/writeback_tests.rs"]
mod writeback_tests;

impl Memory {
    pub(super) fn clear_unpublished(&mut self, plan: &AliasPlan, count: usize) {
        for (_, slot) in plan.fresh(count) {
            assert!(self.shared.pages[slot].backing == Backing::Free);
            self.mmu.scrub_cache(slot);
        }
    }

    // Empty slots belong to CPU 0 until install_aliases publishes the
    // mapping. Reuse the disk staging buffer for successive runs. On
    // failure discard exactly the completed prefix, never a live alias.
    pub(super) fn stage_aliases(
        &mut self,
        plan: &AliasPlan,
        count: usize,
        staging: &mut [[u8; PAGE]],
        ready: bool,
        mut read: impl FnMut(usize, &mut [u8]) -> Result<()>,
    ) -> Result<()> {
        if ready {
            assert!(count <= staging.len());
            for (i, slot) in plan.fresh(count) {
                self.mmu.store_cache(slot, 0, &staging[i]);
            }
            return Ok(());
        }
        if staging.is_empty() && plan.missing != 0 {
            return Err(12);
        }
        let mut cursor = 0;
        while cursor < count {
            if plan.at(cursor).is_some() {
                cursor += 1;
                continue;
            }
            let start = cursor;
            while cursor < count && cursor - start < staging.len() && plan.at(cursor).is_none() {
                cursor += 1;
            }
            let chunk = &mut staging[..cursor - start];
            if let Err(error) = read(start, chunk.as_flattened_mut()) {
                self.clear_unpublished(plan, start);
                return Err(error);
            }
            for (i, page) in chunk.iter().enumerate() {
                self.mmu.store_cache(plan.slot(start + i), 0, page);
            }
        }
        Ok(())
    }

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
        let ready =
            fs.stage_shared_ext4(node, base..stop, map.writable, disk.media, disk.staging)?;

        self.stage_aliases(&plan, count, disk.staging, ready, |start, run| {
            let off = base + start * PAGE;
            let n = run.len().min(size - off);
            if fs.read_ext4_range(node, disk.media, off as u64, &mut run[..n])? != n {
                return Err(5);
            }
            run[n..].fill(0);
            Ok(())
        })?;
        self.publish_staged_aliases(s, &mut Ext4Writeback { fs, disk }, map, &plan)
    }

    pub(super) fn publish_staged_aliases(
        &mut self,
        s: &mut Space,
        backing: &mut impl FileBacking,
        map: Mapping,
        plan: &AliasPlan,
    ) -> Result<()> {
        if let Err(error) = backing.retain_pages(map.node, plan.missing) {
            self.clear_unpublished(plan, map.range.len() / PAGE);
            return Err(error);
        }
        self.install_aliases(s, map, plan);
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
        for (slot, page) in self.shared.live_pages().iter().enumerate() {
            if page.backing != Backing::File(node) {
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
        for (slot, page) in self.shared.live_pages().iter().enumerate() {
            if page.backing != Backing::File(node) {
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
        provider: &mut impl WritebackProvider,
        include: impl Fn(usize, Node) -> bool,
    ) -> Result<()> {
        if self.shared.used == 0 {
            return Ok(());
        }
        let pages = self.shared.live_pages();
        // Submit the selected pages of each inode once, in slot order.
        let mut done = [false; SLOTS];
        for (slot, page) in pages.iter().enumerate() {
            let Backing::File(node) = page.backing else {
                continue;
            };
            // Never-writable pages cannot contain user changes. No
            // transaction or readback is needed for a read-only scan.
            if done[slot] || !page.user_writable || !include(slot, node) || !provider.handles(node)
            {
                continue;
            }
            let selected = pages.iter().enumerate().filter_map(|(i, p)| {
                if p.backing == Backing::File(node) && p.user_writable && include(i, node) {
                    done[i] = true;
                    Some((p.offset, i))
                } else {
                    None
                }
            });
            provider.write_pages(node, selected, |i, data| self.mmu.load_cache(i, data))?;
        }
        Ok(())
    }

    pub(crate) fn reap_shared(&mut self, fs: &mut Vfs<'_>, disk: &mut Disk<'_>) -> Result<()> {
        self.reap_with_backing(&mut Ext4Writeback { fs, disk })
    }

    fn reap_with_backing(&mut self, backing: &mut impl WritebackProvider) -> Result<()> {
        if self.shared.pending {
            // A failed writeback leaves the idle pages and their pins intact
            // so the next reap can retry even though the aliases are gone.
            let result = self.drain_matching(backing, |i, _| self.shared.pages[i].users == 0);
            #[cfg(feature = "diagnostics")]
            if let Err(errno) = result {
                crate::diagnostics::deferred(errno);
            }
            result?;
            self.release_idle(backing);
        }
        Ok(())
    }

    pub(crate) fn sync_disk_pages(
        &self,
        fs: &mut Vfs<'_>,
        disk: &mut Disk<'_>,
        file: Option<Node>,
    ) -> Result<()> {
        self.drain_matching(&mut Ext4Writeback { fs, disk }, |_, n| {
            file.is_none_or(|f| f == n)
        })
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
        self.drain_matching(&mut Ext4Writeback { fs, disk }, |i, _| selected[i])
    }
}
