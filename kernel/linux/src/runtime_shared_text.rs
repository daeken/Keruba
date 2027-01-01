//! Runtime-private executable snapshots retain a shared frame only for
//! the lifetime of their installed aliases and pending mapping operations.
extern crate alloc;

use self::alloc::vec::Vec;
use super::{Entry, Memory, Node, PAGE, Perm, Range, Result, Space, with_pool};

pub(crate) struct TextMapping {
    pub range: Range<usize>,
    pub node: Node,
    pub offset: usize,
    pub backed: usize,
    pub replace: bool,
}

impl Memory {
    // The lookup key is only a hint. A file can have been rewritten
    // while old snapshots are mapped, and the final page is zero padded.
    // Compare the complete candidate before retaining an existing lease.
    fn pin_text(&mut self, node: Node, offset: usize, page: &[u8; PAGE]) -> Option<usize> {
        let mmu = &mut self.mmu;
        if let Some(frame) = self
            .shared
            .text
            .find(node, offset, |frame| mmu.same_runtime_text(frame, page))
        {
            self.shared.frames_mut().retain(frame);
            return Some(frame);
        }

        let mut identity = self.reserve_ids(1).ok()?;
        let frame = with_pool(|pool| pool.take_shared())?;
        if self.shared.text.insert(node, offset, frame).is_err() {
            assert!(with_pool(|pool| pool.release_shared(frame)));
            return None;
        }
        self.mmu.fill_runtime_text(frame, page);
        self.shared.frames_mut().occupy(frame, identity.take());
        self.shared.frames_mut().retain(frame);
        Some(frame)
    }

    pub(super) fn release_text(&mut self, frame: usize) {
        if self.shared.frames_mut().release(frame) {
            self.shared.text.remove(frame);
            self.mmu.scrub_runtime_text(frame);
            assert!(with_pool(|pool| pool.release_scrubbed_shared(frame)));
        }
    }

    /// A false result leaves the old mapping intact and permits private
    /// fallback. File I/O, allocation and pinning precede withdrawal.
    pub(crate) fn map_runtime_text(
        &mut self,
        s: &mut Space,
        map: TextMapping,
        mut read_page: impl FnMut(&mut Self, usize, &mut [u8]) -> Result<()>,
    ) -> Result<bool> {
        self.authorize(s);
        let TextMapping {
            range: Range { start, end },
            node,
            offset,
            backed,
            replace,
        } = map;
        if !Self::valid(start, end) || !offset.is_multiple_of(PAGE) || backed > end - start {
            return Err(22);
        }
        if backed == 0 {
            return Ok(false);
        }
        offset.checked_add(backed).ok_or(75)?;
        if !replace && (start..end).step_by(PAGE).any(|va| self.mapped(s, va)) {
            return Err(17);
        }

        let mut pins = Vec::new();
        if pins.try_reserve_exact(backed.div_ceil(PAGE)).is_err() {
            return Ok(false);
        }
        let tables = s.region_cost(start, end)?;
        let prepared = (|| {
            let mut page = [0; PAGE];
            for off in (0..backed).step_by(PAGE) {
                let count = (backed - off).min(PAGE);
                read_page(self, off, &mut page[..count])?;
                page[count..].fill(0);
                let Some(frame) = self.pin_text(node, offset + off, &page) else {
                    return Ok(false);
                };
                pins.push(frame);
            }
            Ok(tables <= self.available())
        })();
        if prepared != Ok(true) {
            for frame in pins {
                self.release_text(frame);
            }
            return prepared;
        }

        if replace {
            self.unmap(s, start, end)
                .expect("preflighted executable snapshot");
        }
        let backed_end = start + pins.len() * PAGE;
        for (va, frame) in (start..backed_end).step_by(PAGE).zip(pins) {
            self.attach_alias(s, va, Entry::text(frame, Perm::Execute));
            self.release_text(frame);
        }
        for va in (backed_end..end).step_by(PAGE) {
            self.reserve_unbacked(s, va, Perm::Execute, true);
        }
        Ok(true)
    }
}
