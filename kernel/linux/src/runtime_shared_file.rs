//! An inode and page offset identify one cache frame across all aliases.
//! The cache owns a frame reference until the final writeback completes.
extern crate alloc;

use self::alloc::vec::Vec;
use super::{Entry, Memory, NO_MEMORY, Node, PAGE, Perm, Range, Result, Space, with_pool};
use crate::disk::Disk;
use keruba_linux::vfs::Vfs;

pub(crate) struct Mapping {
    pub range: Range<usize>,
    pub node: Node,
    pub offset: usize,
    pub perm: Perm,
    pub writable: bool,
    pub replace: bool,
}

struct PlannedPage {
    index: usize,
    fresh: bool,
}

impl Memory {
    pub(super) fn file_page(&self, entry: Entry) -> usize {
        self.shared
            .file
            .by_frame(entry.index())
            .expect("published file frame")
    }

    /// Resolve the actual page pin, even if the original file descriptor
    /// was closed or sent to another process after mmap.
    pub(crate) fn shared_file_page(
        &self,
        s: &Space,
        va: usize,
    ) -> Option<(Node, usize, Perm, bool)> {
        self.authorize(s);
        let entry = self.alias(s, va).filter(|entry| entry.is_file())?;
        // A dma-buf may export only the middle of a memfd. It retains file
        // cache accounting, but cannot grow into the rest of the source
        // via remap_shared or expose it as a whole-file mapping.
        #[cfg(keruba_gv11b_gr)]
        if entry.is_gpu_file() {
            return None;
        }
        let page = self.shared.file.page(self.file_page(entry));
        let node = page.file;
        Some((node, page.offset, entry.perm(), entry.writable()))
    }

    pub(crate) fn has_shared_writer(&self, file: Node) -> bool {
        self.shared
            .file
            .for_file(file, 0)
            .any(|i| self.shared.file.page(i).writers != 0)
    }

    pub(crate) fn map_shared(
        &mut self,
        s: &mut Space,
        fs: &mut Vfs<'_>,
        mut map: Mapping,
    ) -> Result<()> {
        let (file, writable) = fs.shared_file_view(map.node, map.writable)?;
        if map.perm == Perm::Write && map.writable && !writable {
            return Err(1);
        }
        map.writable = writable;
        let size = file.len();
        self.map_file(s, fs, map, size, None)
    }

    pub(crate) fn map_shared_disk(
        &mut self,
        s: &mut Space,
        fs: &mut Vfs<'_>,
        disk: &mut Disk<'_>,
        map: Mapping,
    ) -> Result<()> {
        let size = usize::try_from(fs.stat(map.node)?.size).map_err(|_| 75)?;
        self.map_file(s, fs, map, size, Some(disk))
    }

    fn map_file(
        &mut self,
        s: &mut Space,
        fs: &mut Vfs<'_>,
        map: Mapping,
        size: usize,
        mut disk: Option<&mut Disk<'_>>,
    ) -> Result<()> {
        self.authorize(s);
        assert!(!self.runs.must_wait());
        let Range { start, end } = map.range;
        if !Self::valid(start, end) || !map.offset.is_multiple_of(PAGE) {
            return Err(22);
        }
        if map.perm == Perm::Execute || (map.perm == Perm::Write && !map.writable) {
            return Err(13);
        }
        let stop = map.offset.checked_add(end - start).ok_or(75)?;
        if stop > size.checked_next_multiple_of(PAGE).ok_or(75)? {
            return Err(95);
        }
        if !map.replace && (start..end).step_by(PAGE).any(|va| self.mapped(s, va)) {
            return Err(17);
        }

        let range = map.offset..stop;
        let count = range.len() / PAGE;
        let mut plan = Vec::new();
        plan.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
        // Metadata and disk I/O can also use the heap. Hold the missing
        // page-table frames until all fallible work has finished.
        let credits = s.region_cost(start, end)?;
        let mut held = Vec::new();
        held.try_reserve_exact(credits).map_err(|_| NO_MEMORY)?;
        let mut pinned = 0;
        let prepared = (|| {
            with_pool(|pool| -> Result<()> {
                for _ in 0..credits {
                    held.push(pool.take_shared().ok_or(NO_MEMORY)?);
                }
                Ok(())
            })?;
            for offset in range.clone().step_by(PAGE) {
                if let Some(index) = self.shared.file.by_file(map.node, offset) {
                    plan.push(PlannedPage {
                        index,
                        fresh: false,
                    });
                    continue;
                }
                let frame = with_pool(|pool| pool.take_shared()).ok_or(NO_MEMORY)?;
                let slot = self
                    .shared
                    .file
                    .stage(map.node, offset, frame, disk.is_some());
                let index = match slot {
                    Ok(index) => index,
                    Err(errno) => {
                        assert!(with_pool(|pool| pool.release_shared(frame)));
                        return Err(errno);
                    }
                };
                plan.push(PlannedPage { index, fresh: true });
            }

            let fresh = plan.iter().filter(|page| page.fresh).count();
            let identities = self.reserve_ids(fresh as u64)?;
            fs.pin_shared(map.node, fresh)?;
            pinned = fresh;
            if let Some(disk) = disk.as_deref_mut() {
                self.fill_disk_frames(fs, disk, &map, size, range.clone(), &plan)?;
            } else {
                let view = fs.file_view(map.node)?;
                for item in plan.iter().filter(|page| page.fresh) {
                    let page = self.shared.file.page(item.index);
                    let mut bytes = [0; PAGE];
                    view.read(page.offset, &mut bytes);
                    self.mmu.store_cache(page.frame, 0, &bytes);
                }
                if map.writable {
                    fs.prepare_shared_resident(map.node, range)?;
                }
            }
            Ok(identities)
        })();

        with_pool(|pool| {
            for &frame in &held {
                assert!(pool.release_shared(frame));
            }
        });
        drop(held);
        let mut identities = match prepared {
            Ok(identities) => identities,
            Err(errno) => {
                for item in plan.into_iter().filter(|item| item.fresh) {
                    let page = self.shared.file.discard(item.index);
                    assert!(with_pool(|pool| pool.release_shared(page.frame)));
                }
                for _ in 0..pinned {
                    fs.unpin_shared(map.node);
                }
                return Err(errno);
            }
        };

        if map.replace {
            self.unmap(s, start, end)
                .expect("checked file mapping range");
        }
        for (va, item) in (start..end).step_by(PAGE).zip(plan) {
            let frame = self.shared.file.page(item.index).frame;
            if item.fresh {
                self.shared.file.publish(item.index);
                self.shared.frames_mut().occupy(frame, identities.take());
                self.shared.frames_mut().retain(frame);
            }
            self.attach_alias(s, va, Entry::file(frame, map.perm, map.writable));
        }
        Ok(())
    }

    fn fill_disk_frames(
        &mut self,
        fs: &mut Vfs<'_>,
        disk: &mut Disk<'_>,
        map: &Mapping,
        size: usize,
        range: Range<usize>,
        plan: &[PlannedPage],
    ) -> Result<()> {
        let ready =
            fs.stage_shared_ext4(map.node, range, map.writable, disk.media, disk.staging)?;
        let mut cursor = 0;
        while cursor < plan.len() {
            if !plan[cursor].fresh {
                cursor += 1;
                continue;
            }
            if ready {
                let frame = self.shared.file.page(plan[cursor].index).frame;
                self.mmu.store_cache(frame, 0, &disk.staging[cursor]);
                cursor += 1;
                continue;
            }
            if disk.staging.is_empty() {
                return Err(NO_MEMORY);
            }
            let limit = plan.len().min(cursor.saturating_add(disk.staging.len()));
            let count = plan[cursor..limit]
                .iter()
                .take_while(|page| page.fresh)
                .count();
            let blocks = &mut disk.staging[..count];
            let bytes = blocks.as_flattened_mut();
            let offset = map.offset + cursor * PAGE;
            let len = bytes.len().min(size - offset);
            if fs.read_ext4_range(map.node, disk.media, offset as u64, &mut bytes[..len])? != len {
                return Err(5);
            }
            bytes[len..].fill(0);
            for (item, bytes) in plan[cursor..cursor + count].iter().zip(blocks) {
                let frame = self.shared.file.page(item.index).frame;
                self.mmu.store_cache(frame, 0, bytes);
            }
            cursor += count;
        }
        Ok(())
    }

    pub(crate) fn overlay_disk_pages(
        &mut self,
        fs: &Vfs<'_>,
        node: Node,
        offset: usize,
        bytes: &mut [u8],
    ) {
        if bytes.is_empty() || !fs.has_shared_pages(node) || !fs.on_ext4(node) {
            return;
        }
        assert!(!self.runs.must_wait());
        let end = offset + bytes.len();
        let mut page_bytes = [0; PAGE];
        for i in self.shared.file.for_file(node, offset / PAGE * PAGE) {
            let page = self.shared.file.page(i);
            if page.offset >= end {
                break;
            }
            let start = offset.max(page.offset);
            let stop = end.min(page.offset + PAGE);
            self.mmu.load_cache(page.frame, &mut page_bytes);
            bytes[start - offset..stop - offset]
                .copy_from_slice(&page_bytes[start - page.offset..stop - page.offset]);
        }
    }

    pub(crate) fn flush_shared(&mut self, fs: &mut Vfs<'_>, node: Node, range: Range<usize>) {
        if range.is_empty() || !fs.has_shared_pages(node) || fs.on_ext4(node) {
            return;
        }
        assert!(!self.runs.must_wait());
        let mut bytes = [0; PAGE];
        for i in self.shared.file.for_file(node, range.start / PAGE * PAGE) {
            let page = self.shared.file.page(i);
            if page.offset >= range.end {
                break;
            }
            if page.may_be_dirty {
                self.mmu.load_cache(page.frame, &mut bytes);
                fs.writeback_shared(node, page.offset, &bytes);
            }
        }
    }

    #[cfg(feature = "xavier-kms")]
    pub(crate) fn snapshot_frame(
        &mut self,
        fs: &Vfs<'_>,
        node: Node,
        output: &mut [keruba_linux::drm::FramePage],
    ) -> Result<()> {
        // A running root with file aliases would require the dispatcher
        // to wait. The cache retains each frame throughout this copy.
        assert!(!self.runs.must_wait());
        if fs.on_ext4(node) {
            return Err(5);
        }
        let view = fs.file_view(node)?;
        let cache = &self.shared.file;
        let cached = cache.for_file(node, 0).map(|i| {
            let page = cache.page(i);
            debug_assert!(!page.disk);
            (page.offset, page.frame)
        });
        let mmu = &mut self.mmu;
        keruba_linux::drm::snapshot_pages(&view, output, cached, |frame, dst| {
            mmu.load_cache(frame, dst);
        })
    }

    fn refresh_file_pages(
        &mut self,
        node: Node,
        range: Range<usize>,
        mut read: impl FnMut(usize, &mut [u8]),
    ) {
        if range.is_empty() {
            return;
        }
        assert!(!self.runs.must_wait());
        let mut bytes = [0; PAGE];
        for i in self.shared.file.for_file(node, range.start / PAGE * PAGE) {
            let page = self.shared.file.page(i);
            if page.offset >= range.end {
                break;
            }
            let start = range.start.max(page.offset);
            let end = range.end.min(page.offset + PAGE);
            let data = &mut bytes[..end - start];
            read(start, data);
            self.mmu.store_cache(page.frame, start - page.offset, data);
        }
    }

    pub(crate) fn update_shared(&mut self, fs: &Vfs<'_>, node: Node, range: Range<usize>) {
        if !fs.has_shared_pages(node) || range.is_empty() {
            return;
        }
        if fs.on_ext4(node) {
            self.refresh_file_pages(node, range, |_, data| data.fill(0));
            return;
        }
        let view = fs.file_view(node).expect("pinned resident file");
        self.refresh_file_pages(
            node,
            range.start..range.end.min(view.len()),
            |offset, data| {
                assert_eq!(view.read(offset, data), data.len());
            },
        );
    }

    pub(crate) fn update_after_write(
        &mut self,
        fs: &Vfs<'_>,
        node: Node,
        previous: usize,
        end: usize,
        accepted: &[u8],
    ) {
        let start = end - accepted.len();
        if fs.on_ext4(node) {
            self.refresh_file_pages(node, previous..start, |_, data| data.fill(0));
            self.refresh_file_pages(node, start..end, |offset, data| {
                let begin = offset - start;
                data.copy_from_slice(&accepted[begin..begin + data.len()]);
            });
        } else {
            self.update_shared(fs, node, start.min(previous)..end);
        }
    }

    pub(crate) fn sync_mapping(
        &mut self,
        fs: &mut Vfs<'_>,
        s: &Space,
        start: usize,
        end: usize,
    ) -> Result<()> {
        self.authorize(s);
        assert!(!self.runs.must_wait());
        for va in (start..end).step_by(PAGE) {
            if !self.mapped(s, va) {
                return Err(NO_MEMORY);
            }
        }
        let mut bytes = [0; PAGE];
        for va in (start..end).step_by(PAGE) {
            let Some(entry) = self.alias(s, va).filter(|entry| entry.is_file()) else {
                continue;
            };
            let page = self.shared.file.page(self.file_page(entry));
            if !page.disk && page.may_be_dirty {
                self.mmu.load_cache(page.frame, &mut bytes);
                fs.writeback_shared(page.file, page.offset, &bytes);
            }
        }
        Ok(())
    }

    fn sync_disk_where(
        &mut self,
        fs: &mut Vfs<'_>,
        disk: &mut Disk<'_>,
        include: impl Fn(&super::Tables, usize) -> bool,
    ) -> Result<()> {
        assert!(!self.runs.must_wait());
        let files = &self.shared.file;
        let mut selected = files
            .ordered_after(None)
            .filter_map(|i| {
                let page = files.page(i);
                (page.disk && page.may_be_dirty && include(&self.shared, i)).then_some((
                    page.file,
                    page.offset,
                    page.frame,
                ))
            })
            .peekable();
        let mmu = &mut self.mmu;
        while let Some(&(file, _, _)) = selected.peek() {
            let pages = core::iter::from_fn(|| {
                let &(next, offset, frame) = selected.peek()?;
                if file != next {
                    return None;
                }
                selected.next();
                Some((offset, frame))
            });
            fs.writeback_shared_ext4(
                file,
                pages,
                |frame, bytes| mmu.load_cache(frame, bytes),
                disk.media,
                disk.staging,
            )?;
            while selected.peek().is_some_and(|&(next, _, _)| next == file) {
                selected.next();
            }
        }
        Ok(())
    }

    pub(crate) fn sync_disk_pages(
        &mut self,
        fs: &mut Vfs<'_>,
        disk: &mut Disk<'_>,
        node: Option<Node>,
    ) -> Result<()> {
        self.sync_disk_where(fs, disk, |tables, i| {
            node.is_none_or(|node| tables.file.page(i).file == node)
        })
    }

    pub(crate) fn sync_disk_range(
        &mut self,
        fs: &mut Vfs<'_>,
        disk: &mut Disk<'_>,
        s: &Space,
        range: Range<usize>,
    ) -> Result<()> {
        let mut selected = Vec::new();
        for va in range.step_by(PAGE) {
            if let Some(entry) = self.alias(s, va).filter(|entry| entry.is_file()) {
                let index = self.file_page(entry);
                if self.shared.file.page(index).disk {
                    selected.try_reserve(1).map_err(|_| NO_MEMORY)?;
                    selected.push(index);
                }
            }
        }
        selected.sort_unstable();
        self.sync_disk_where(fs, disk, |_, i| selected.binary_search(&i).is_ok())
    }

    pub(crate) fn reap_shared(&mut self, fs: &mut Vfs<'_>, disk: &mut Disk<'_>) -> Result<()> {
        if !self.shared.pending {
            return Ok(());
        }
        // A device error leaves idle frames and their inode pins alive.
        self.sync_disk_where(fs, disk, |tables, i| {
            tables.frames().users(tables.file.page(i).frame) == 1
        })?;
        let mut previous = None;
        let mut bytes = [0; PAGE];
        loop {
            let idle = self
                .shared
                .file
                .ordered_after(previous)
                .find(|&i| self.shared.frames().users(self.shared.file.page(i).frame) == 1);
            let Some(index) = idle else { break };
            let page = self.shared.file.remove(index);
            previous = Some((page.file, page.offset));
            if !page.disk && page.may_be_dirty {
                self.mmu.load_cache(page.frame, &mut bytes);
                fs.writeback_shared(page.file, page.offset, &bytes);
            }
            assert!(self.shared.frames_mut().release(page.frame));
            assert!(with_pool(|pool| pool.release_shared(page.frame)));
            fs.unpin_shared(page.file);
        }
        self.shared.pending = false;
        Ok(())
    }
}
