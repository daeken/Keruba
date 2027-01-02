//! Private ext4 mappings. Stage consecutive file pages together so the
//! filesystem can walk an extent once and issue contiguous reads.
use crate::memory::{Memory, Perm, Space};
use core::ops::Range;
use keruba_linux::{ext4::Block, layout::PAGE, vfs::Result};

pub(super) struct Private {
    pub range: Range<usize>,
    pub perm: Perm,
    pub backed: usize,
    pub replace: bool,
}

impl Private {
    /// The caller has checked an aligned range and exclusive access to
    /// the address space. A replacement may change live pages, so finish
    /// every fallible read before the single replacing operation. A new
    /// mapping has no old contents and can be rolled back in batches.
    pub fn map(
        self,
        memory: &mut Memory,
        space: &mut Space,
        staging: &mut [Block],
        mut read: impl FnMut(&mut Memory, usize, &mut [u8]) -> Result<()>,
    ) -> Result<()> {
        let Self {
            range,
            perm,
            backed,
            replace,
        } = self;
        debug_assert!(backed <= range.len());
        if replace && backed.div_ceil(PAGE) > staging.len() {
            return Err(12);
        }
        // A device with no scratch area can still stream into a hole.
        let mut single = [0; PAGE];
        let buffer = if staging.is_empty() {
            &mut single[..]
        } else {
            staging.as_flattened_mut()
        };
        let mut at = range.start;
        let result = (|| {
            while at < range.end {
                let off = at - range.start;
                let len = (backed - off).min(buffer.len());
                let data = &mut buffer[..len];
                if len != 0 {
                    read(memory, off, data)?;
                }
                // Only the last batch can end partway through a page.
                // Include all remaining whole pages past EOF in its range
                // so map_private reserves them without supplying bytes.
                let end = if off + len == backed {
                    range.end
                } else {
                    at + len
                };
                memory.map_private(space, at..end, perm, len, replace, |i| {
                    &data[i..len.min(i + PAGE)]
                })?;
                at = end;
            }
            Ok(())
        })();
        if result.is_err() && at != range.start {
            debug_assert!(!replace);
            memory.unmap(space, range.start, at)?;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::START;

    #[test]
    fn reads_one_run_per_batch_and_reserves_whole_pages_past_eof() {
        let mut memory = crate::memory::test_bank();
        let mut space = memory.space().unwrap();
        memory.activate(&space);
        let mut staging = [[0xcc; PAGE]; 2];
        let mut reads = std::vec::Vec::new();
        Private {
            range: START..START + 7 * PAGE,
            perm: Perm::Read,
            backed: 4 * PAGE + 3,
            replace: false,
        }
        .map(&mut memory, &mut space, &mut staging, |_, off, out| {
            reads.push((off, out.len()));
            out.fill((off / PAGE + 1) as u8);
            Ok(())
        })
        .unwrap();
        assert_eq!(reads, [(0, 2 * PAGE), (2 * PAGE, 2 * PAGE), (4 * PAGE, 3)]);
        let mut bytes = [0xff; 6];
        memory
            .read(&space, START + 4 * PAGE - 1, &mut bytes)
            .unwrap();
        assert_eq!(bytes, [3, 5, 5, 5, 0, 0]);
        assert!(memory.mapped(&space, START + 6 * PAGE));
        assert!(memory.read(&space, START + 5 * PAGE, &mut bytes).is_err());
        memory.destroy(space);
        memory.assert_drained();
    }

    #[test]
    fn completely_past_eof_needs_no_io_or_staging_space() {
        let mut memory = crate::memory::test_bank();
        let mut space = memory.space().unwrap();
        memory.activate(&space);
        memory
            .map(&mut space, START, START + PAGE, Perm::Read, b"old")
            .unwrap();
        Private {
            range: START..START + 2 * PAGE,
            perm: Perm::Read,
            backed: 0,
            replace: true,
        }
        .map(&mut memory, &mut space, &mut [], |_, _, _| panic!())
        .unwrap();
        for address in [START, START + PAGE] {
            assert!(memory.mapped(&space, address));
            assert!(memory.read(&space, address, &mut [0]).is_err());
        }
        memory.destroy(space);
        memory.assert_drained();
    }

    #[test]
    fn late_read_failure_removes_only_the_new_prefix() {
        let mut memory = crate::memory::test_bank();
        let mut space = memory.space().unwrap();
        memory.activate(&space);
        memory
            .map(&mut space, START, START + PAGE, Perm::Write, b"live")
            .unwrap();
        for width in [0, 2] {
            let mut staging = std::vec![[0; PAGE]; width];
            let request = Private {
                range: START + PAGE..START + 6 * PAGE,
                perm: Perm::Write,
                backed: 5 * PAGE,
                replace: false,
            };
            let r = request.map(&mut memory, &mut space, &mut staging, |_, off, out| {
                if off == 4 * PAGE {
                    return Err(5);
                }
                out.fill(3);
                Ok(())
            });
            assert_eq!(r, Err(5));
            for page in 1..6 {
                assert!(!memory.mapped(&space, START + page * PAGE));
            }
            let mut copy = [0; 4];
            memory.read(&space, START, &mut copy).unwrap();
            assert_eq!(&copy, b"live");
        }
        memory.destroy(space);
        memory.assert_drained();
    }

    #[test]
    fn replacement_never_copies_a_partial_snapshot() {
        let mut memory = crate::memory::test_bank();
        let mut space = memory.space().unwrap();
        memory.activate(&space);
        let range = START..START + 2 * PAGE;
        memory
            .map(&mut space, START, range.end, Perm::Write, b"old")
            .unwrap();
        let request = || Private {
            range: range.clone(),
            perm: Perm::Read,
            backed: PAGE + 1,
            replace: true,
        };
        let mut staging = [[0; PAGE]; 2];
        let r = request().map(
            &mut memory,
            &mut space,
            &mut staging[..1],
            |_, _, _| panic!(),
        );
        assert_eq!(r, Err(12));
        let r = request().map(&mut memory, &mut space, &mut staging, |_, off, out| {
            assert_eq!((off, out.len()), (0, PAGE + 1));
            out.fill(0x33);
            Err(5)
        });
        assert_eq!(r, Err(5));
        let mut copy = [0; 3];
        memory.read(&space, START, &mut copy).unwrap();
        assert_eq!(&copy, b"old");
        request()
            .map(&mut memory, &mut space, &mut staging, |_, _, out| {
                out.fill(0x44);
                Ok(())
            })
            .unwrap();
        memory.read(&space, START + PAGE - 1, &mut copy).unwrap();
        assert_eq!(copy, [0x44, 0x44, 0]);
        memory.destroy(space);
        memory.assert_drained();
    }
}
