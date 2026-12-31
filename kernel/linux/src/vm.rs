//! A Linux process gets a low static image, an upward-growing brk, a separate
//! anonymous/file-private mapping area, and a guarded user stack. Eager pages
//! keep faults out of the privileged copy and scheduler paths.

use crate::{Kernel, memory::Perm};
use keruba_linux::{fd::Target, layout::PAGE, vfs::Result};

const START: usize = 0x1000_0000;
const END: usize = 0x3800_0000;
const HEAP_END: usize = 0x0800_0000;
const FIXED: usize = 0x10;
const ANON: usize = 0x20;
const NOREPLACE: usize = 0x100000;
// The native x86 adapter can honor MAP_32BIT with this mapping arena.
#[cfg(keruba_x86)]
const _: () = assert!(END <= 1 << 31);

fn protection(prot: usize) -> Result<Perm> {
    match prot {
        0 => Ok(Perm::None),
        1 => Ok(Perm::Read),
        2 | 3 => Ok(Perm::Write),
        4..=7 => Err(13),
        _ => Err(22),
    }
}
fn bounds(start: usize, len: usize) -> Result<usize> {
    if !start.is_multiple_of(PAGE) || len == 0 {
        return Err(22);
    }
    let end = start
        .checked_add(len)
        .and_then(|v| v.checked_next_multiple_of(PAGE))
        .ok_or(12)?;
    if start < START || end > END {
        return Err(12);
    }
    Ok(end)
}

impl Kernel<'_> {
    fn brk(&mut self, want: usize) -> usize {
        let t = &mut self.tasks[self.current];
        let old = t.brk;
        if want < t.floor || want > HEAP_END {
            return old;
        }
        let before = old.next_multiple_of(PAGE);
        let after = want.next_multiple_of(PAGE);
        let space = &mut t.ctx_mut().space;
        let done = if after > before {
            self.memory.map(space, before, after, Perm::Write, &[])
        } else if before > after {
            self.memory.unmap(space, after, before)
        } else {
            Ok(())
        };
        if done.is_err() {
            return old;
        }
        t.brk = want;
        want
    }
    fn mmap(&mut self, a: [usize; 6]) -> Result<usize> {
        let [hint, len, prot, flags, fd, offset] = a;
        if len == 0 || !offset.is_multiple_of(PAGE) {
            return Err(22);
        }
        if flags & 3 != 2
            || flags & !(3 | FIXED | ANON | NOREPLACE | 0x4000 | 0x20000 | 0x8000 | 0x800) != 0
        {
            return Err(95);
        }
        let perm = protection(prot)?;
        let bytes = len
            .checked_next_multiple_of(PAGE)
            .filter(|b| *b <= END - START)
            .ok_or(12)?;
        let file = if flags & ANON != 0 {
            None
        } else {
            let Target::File(node) = self.fd_target(fd as i32)? else {
                return Err(19);
            };
            if self.files.getfl(&self.task().fds, fd as i32)? & 3 == 1 {
                return Err(13);
            }
            Some(node)
        };
        let fixed = flags & (FIXED | NOREPLACE) != 0;
        let mut start = if fixed { hint } else { hint & !(PAGE - 1) };
        let s = &self.task().ctx().space;
        let clear = |at: usize| {
            bounds(at, bytes)
                .is_ok_and(|end| (at..end).step_by(PAGE).all(|v| !self.memory.mapped(s, v)))
        };
        if fixed {
            bounds(start, bytes)?;
            if !clear(start) {
                return Err(if flags & NOREPLACE != 0 { 17 } else { 95 });
            }
        } else if !clear(start) {
            start = START;
            while start <= END - bytes {
                let conflict = (start..start + bytes)
                    .step_by(PAGE)
                    .find(|va| self.memory.mapped(s, *va));
                match conflict {
                    None => break,
                    Some(va) => start = va + PAGE,
                }
            }
            if start > END - bytes {
                return Err(12);
            }
        }
        #[cfg(feature = "disk")]
        if let Some(node) = file
            && self.fs.ext4_unloaded(node)
        {
            // A private mapping is a snapshot. Populate pages in place
            // and withdraw any prefix if either I/O or allocation fails.
            let size = self.fs.stat(node)?.size;
            let remaining = size.saturating_sub(offset as u64);
            if remaining == 0 || remaining.div_ceil(PAGE as u64) < (bytes / PAGE) as u64 {
                return Err(95);
            }
            let s = &mut self.tasks[self.current].ctx_mut().space;
            let mut page = [0u8; PAGE];
            for va in (start..start + bytes).step_by(PAGE) {
                let pos = offset as u64 + (va - start) as u64;
                let mapped = self
                    .fs
                    .read_ext4_range(node, self.disk.media, pos, &mut page)
                    .and_then(|read| self.memory.map(s, va, va + PAGE, perm, &page[..read]));
                if let Err(e) = mapped {
                    if va > start {
                        self.memory.unmap(s, start, va)?;
                    }
                    return Err(e);
                }
            }
            return Ok(start);
        }
        let init = if let Some(node) = file {
            let data = self.fs.regular(node)?;
            if offset >= data.len() || bytes > data.len().next_multiple_of(PAGE) - offset {
                return Err(95);
            }
            &data[offset..(offset + bytes).min(data.len())]
        } else {
            &[][..]
        };
        let s = &mut self.tasks[self.current].ctx_mut().space;
        self.memory.map(s, start, start + bytes, perm, init)?;
        Ok(start)
    }
    pub(crate) fn vm_call(&mut self, n: usize, a: [usize; 6]) -> Result<usize> {
        match n {
            214 => Ok(self.brk(a[0])),
            215 => {
                let end = bounds(a[0], a[1])?;
                self.memory
                    .unmap(&mut self.tasks[self.current].ctx_mut().space, a[0], end)?;
                Ok(0)
            }
            222 => self.mmap(a),
            226 => {
                if a[1] == 0 {
                    return Ok(0);
                }
                let end = if (0x10000..HEAP_END).contains(&a[0]) {
                    if !a[0].is_multiple_of(PAGE) {
                        return Err(22);
                    }
                    a[0].checked_add(a[1])
                        .and_then(|v| v.checked_next_multiple_of(PAGE))
                        .filter(|v| *v <= HEAP_END)
                        .ok_or(12)?
                } else {
                    bounds(a[0], a[1])?
                };
                self.memory.protect(
                    &mut self.tasks[self.current].ctx_mut().space,
                    a[0],
                    end,
                    protection(a[2])?,
                )?;
                Ok(0)
            }
            _ => Err(38),
        }
    }
}
