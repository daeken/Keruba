//! Resize a contiguous MAP_SHARED file mapping, including after close(2).
//! Wayland passes a memfd for a pool once and announces later growth in bytes.
//! The old aliases stay live until the replacement has acquired all its pins.
use super::{END, Kernel, PAGE, Result, START, bounds, rounded_end};
use crate::memory::Mapping;
use core::ops::Range;

const MAYMOVE: usize = 1;
const EFAULT: i32 = 14;
const ENOMEM: i32 = 12;

fn room(old: &Range<usize>, size: usize, mut occupied: impl FnMut(usize) -> bool) -> bool {
    old.start.checked_add(size).is_some_and(|end| {
        super::mmap_span(old.start, end) && !(old.end..end).step_by(PAGE).any(&mut occupied)
    })
}

impl Kernel<'_> {
    pub(super) fn remap_shared(&mut self, args: [usize; 6]) -> Result<usize> {
        let [start, old_size, new_size, flags, ..] = args;
        if flags & !MAYMOVE != 0 {
            // No fixed destinations or DONTUNMAP until those lifetimes are modeled.
            return Err(22);
        }
        let old = start..bounds(start, old_size)?;
        let size = rounded_end(0, new_size)?;
        let vm = &mut self.spaces[self.tasks[self.current].mm];
        let space = vm.space();
        let (node, offset, perm, writable) =
            self.memory.shared_file_page(space, start).ok_or(EFAULT)?;
        for va in (start + PAGE..old.end).step_by(PAGE) {
            let at = offset.checked_add(va - start).ok_or(EFAULT)?;
            if self.memory.shared_file_page(space, va) != Some((node, at, perm, writable)) {
                return Err(EFAULT);
            }
        }

        if size <= old.len() {
            if size < old.len() {
                self.memory.unmap(vm.space_mut(), start + size, old.end)?;
                vm.search.reopen(start + size);
            }
            return Ok(start);
        }

        let occupied = |va| self.memory.mapped(space, va);
        let mut search = vm.search;
        let (range, offset) = if room(&old, size, occupied) {
            (
                old.end..start + size,
                offset.checked_add(old.len()).ok_or(75)?,
            )
        } else {
            if flags & MAYMOVE == 0 {
                return Err(ENOMEM);
            }
            let dst = search.find(START..END, size, occupied).ok_or(ENOMEM)?;
            (dst..dst + size, offset)
        };
        let moved = range.start != old.end;
        let dst = if moved { range.start } else { start };
        let map = Mapping {
            range,
            node,
            offset,
            perm,
            writable,
            replace: false,
        };
        let space = vm.space_mut();
        if self.fs.on_ext4(node) {
            self.memory
                .map_shared_disk(space, &mut self.fs, &mut self.disk, map)?;
        } else {
            self.memory.map_shared(space, &mut self.fs, map)?;
        }
        if moved {
            // Two disjoint mappings of the same frames now exist. Unmapping the
            // validated source cannot discard the only copy of a dirty page.
            self.memory
                .unmap(space, old.start, old.end)
                .expect("checked remap source");
            search.reopen(start);
            vm.search = search;
        }
        Ok(dst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn growth_checks_only_the_new_pages_and_stays_in_one_arena() {
        let src = START..START + PAGE;
        assert!(room(&src, PAGE * 3, |va| va == START || va == START + PAGE * 3));
        assert!(!room(&src, PAGE * 3, |va| va == START + PAGE * 2));
        assert!(!room(&(END - PAGE..END), PAGE * 2, |_| false));
        assert!(!room(&src, usize::MAX, |_| false));
    }
}
