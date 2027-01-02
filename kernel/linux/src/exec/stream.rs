//! Exec for unloaded ext4 files larger than the cache. Only borrow the
//! disk scratch area while parsing metadata or populating a candidate.
//! No part of the new address space is active until all reads succeed.
use super::{ELIBBAD, ENOEXEC, Node, PAGE, ROOT, Result, Vfs, elf};
use crate::disk::{Disk, Media};
use core::ops::Range;

const EIO: i32 = 5;

pub(super) struct File<'a> {
    pub fs: &'a Vfs<'a>,
    pub node: Node,
}

impl File<'_> {
    fn read(&self, media: &mut dyn Media, offset: usize, dst: &mut [u8]) -> Result<()> {
        let n = self
            .fs
            .read_ext4_range(self.node, media, offset as u64, dst)?;
        if n != dst.len() {
            return Err(EIO);
        }
        Ok(())
    }

    pub fn plan(
        &self,
        disk: &mut Disk<'_>,
        interpreter: bool,
    ) -> Result<(elf::Plan, Option<Node>)> {
        let size = usize::try_from(self.fs.stat(self.node)?.size).map_err(|_| EIO)?;
        let mut scratch = [0; PAGE];
        let plan = metadata(size, interpreter, &mut scratch, |offset, dst| {
            self.read(disk.media, offset, dst)
        })?;
        let node = if let Some(path) = plan.interpreter_range() {
            let name = scratch.get_mut(..path.len()).ok_or(ENOEXEC)?;
            self.read(disk.media, path.start, name)?;
            Some(self.fs.lookup(ROOT, name, true)?)
        } else {
            None
        };
        Ok((plan, node))
    }

    pub fn segment(
        &self,
        disk: &mut Disk<'_>,
        offset: usize,
        backed: usize,
        range: Range<usize>,
        map: impl FnMut(Range<usize>, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let mut single = [0; PAGE];
        let buffer = if disk.staging.is_empty() {
            &mut single[..]
        } else {
            disk.staging.as_flattened_mut()
        };
        populate(
            range,
            backed,
            buffer,
            |off, out| self.read(disk.media, offset + off, out),
            map,
        )
    }
}

// A program header table often shares a page with the ELF header. Static
// images may also need several records from a distant section table.
fn metadata(
    size: usize,
    interpreter: bool,
    buf: &mut [u8; PAGE],
    mut read: impl FnMut(usize, &mut [u8]) -> Result<()>,
) -> Result<elf::Plan> {
    let mut cached = None;
    let mut error = if interpreter { ELIBBAD } else { ENOEXEC };
    elf::parse_reader(size, interpreter, |mut at, mut out| {
        while !out.is_empty() {
            let base = at & !(PAGE - 1);
            if cached != Some(base) {
                let page = &mut buf[..PAGE.min(size - base)];
                read(base, page).map_err(|e| {
                    error = e;
                    elf::Error::Truncated
                })?;
                cached = Some(base);
            }
            let n = (PAGE - (at - base)).min(out.len());
            out[..n].copy_from_slice(&buf[at - base..at - base + n]);
            at += n;
            out = &mut out[n..];
        }
        Ok(())
    })
    .map_err(|_| error)
}

// The final map includes all remaining BSS pages. Unlike the part of a
// file mmap past EOF these pages must be readable as zeros. The caller
// discards the entire inactive candidate on either I/O or mapping failure.
fn populate(
    range: Range<usize>,
    backed: usize,
    buf: &mut [u8],
    mut read: impl FnMut(usize, &mut [u8]) -> Result<()>,
    mut map: impl FnMut(Range<usize>, &[u8]) -> Result<()>,
) -> Result<()> {
    debug_assert!(backed <= range.len() && !buf.is_empty() && buf.len().is_multiple_of(PAGE));
    let mut done = 0;
    loop {
        let count = buf.len().min(backed - done);
        let data = &mut buf[..count];
        if !data.is_empty() {
            read(done, data)?;
        }
        let next = done + data.len();
        let end = if next == backed {
            range.end
        } else {
            range.start + next
        };
        map(range.start + done..end, data)?;
        if next == backed {
            return Ok(());
        }
        done = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Perm;
    use std::vec::Vec;

    #[test]
    fn header_crossing_a_page_does_not_pull_in_the_rest_of_the_file() {
        // Force a program header to straddle two pages. A static ET_EXEC
        // inspects the kind before reading the complete header.
        let mut file = [0u8; 2 * PAGE];
        file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        let machine: u16 = if cfg!(keruba_x86) { 62 } else { 183 };
        file[16..18].copy_from_slice(&2u16.to_le_bytes());
        file[18..20].copy_from_slice(&machine.to_le_bytes());
        file[20..24].copy_from_slice(&1u32.to_le_bytes());
        file[24..32].copy_from_slice(&0x400080u64.to_le_bytes());
        let off = PAGE - 24;
        file[32..40].copy_from_slice(&off.to_le_bytes());
        file[52..58].copy_from_slice(&[64, 0, 56, 0, 1, 0]);
        let ph = &mut file[off..off + 56];
        ph[0] = 1;
        ph[4] = 5;
        ph[16..24].copy_from_slice(&0x400000u64.to_le_bytes());
        ph[32..40].copy_from_slice(&(2 * PAGE).to_le_bytes());
        ph[40..48].copy_from_slice(&(3 * PAGE).to_le_bytes());
        ph[48..56].copy_from_slice(&PAGE.to_le_bytes());
        let mut reads = Vec::new();
        let plan = metadata(512 << 20, false, &mut [0; PAGE], |offset, dst| {
            reads.push((offset, dst.len()));
            dst.copy_from_slice(&file[offset..offset + dst.len()]);
            Ok(())
        })
        .unwrap();
        assert_eq!(reads, [(0, PAGE), (PAGE, PAGE)]);
        assert_eq!(plan.phdr, 0x400000 + off);
        assert_eq!(plan.brk, 0x403000);
    }

    #[test]
    fn format_and_read_errors_stay_distinct() {
        for (interp, expected) in [(false, ENOEXEC), (true, ELIBBAD)] {
            let mut buf = [0; PAGE];
            assert_eq!(
                metadata(49, interp, &mut buf, |off, dst| {
                    assert_eq!((off, dst.len()), (0, 49));
                    Ok(())
                })
                .unwrap_err(),
                expected
            );
            assert_eq!(
                metadata(PAGE, interp, &mut buf, |_, _| Err(EIO)).unwrap_err(),
                EIO
            );
        }
    }

    #[test]
    fn partial_page_and_full_bss_are_readable_zeros() {
        let mut memory = crate::memory::test_bank();
        let mut space = memory.space().unwrap();
        let base = 0x400000;
        let mut reads = Vec::new();
        for (start, backed) in [(base, 3 * PAGE + 31), (base + 8 * PAGE, 0)] {
            populate(
                start..start + 7 * PAGE,
                backed,
                &mut [0x81; 2 * PAGE],
                |offset, dst| {
                    reads.push((offset, dst.len()));
                    dst.fill(0x47);
                    Ok(())
                },
                |r, data| memory.map(&mut space, r.start, r.end, Perm::Write, data),
            )
            .unwrap();
        }
        assert_eq!(reads, [(0, 2 * PAGE), (2 * PAGE, PAGE + 31)]);
        memory.activate(&space);
        let mut seen = [0xff; 2];
        memory
            .read(&space, base + 3 * PAGE + 30, &mut seen)
            .unwrap();
        assert_eq!(seen, [0x47, 0]);
        for off in [6 * PAGE, 8 * PAGE, 14 * PAGE] {
            memory.read(&space, base + off, &mut seen).unwrap();
            assert_eq!(seen, [0, 0]);
        }
        memory.destroy(space);
        memory.assert_drained();
    }

    #[test]
    fn a_failed_read_is_never_mapped_and_does_not_change_the_live_image() {
        let mut memory = crate::memory::test_bank();
        let mut caller = memory.space().unwrap();
        let base = 0x400000;
        memory
            .map(&mut caller, base, base + PAGE, Perm::Read, b"old")
            .unwrap();
        memory.activate(&caller);
        let mut candidate = memory.space().unwrap();
        let mut batches = 0;
        let result = populate(
            base..base + 4 * PAGE,
            3 * PAGE,
            &mut [0; PAGE],
            |off, bytes| {
                bytes.fill(0xaa);
                if off == PAGE { Err(EIO) } else { Ok(()) }
            },
            |r, bytes| {
                batches += 1;
                memory.map(&mut candidate, r.start, r.end, Perm::Execute, bytes)
            },
        );
        assert_eq!(result, Err(EIO));
        assert_eq!(batches, 1);
        memory.destroy(candidate);
        let mut word = [0; 3];
        memory.read(&caller, base, &mut word).unwrap();
        assert_eq!(&word, b"old");
        memory.destroy(caller);
        memory.assert_drained();
    }
}
