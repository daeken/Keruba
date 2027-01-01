//! Classic ext4_dir_entry_2 records. The filetype feature is mandatory.
//! Check every block independently. The last record consumes the tail.
#[cfg(test)]
use super::ENOSPC;
use super::record;
use super::{BLOCK_SIZE, Block, EINVAL, Result, S_IFDIR, S_IFLNK, S_IFREG};

pub(super) fn tag(kind: u32) -> Result<u8> {
    match kind {
        S_IFREG => Ok(1),
        S_IFDIR => Ok(2),
        S_IFLNK => Ok(7),
        _ => Err(95),
    }
}

pub(super) fn decode(
    block: &Block,
    limit: usize,
    mut visit: impl FnMut(u32, u8, &[u8]) -> Result<()>,
) -> Result<()> {
    let mut p = 0;
    while p < limit {
        let tail = block.get(p..limit).ok_or(EINVAL)?;
        if tail.len() < 8 {
            return Err(EINVAL);
        }
        let ino = u32::from_le_bytes(tail[0..4].try_into().unwrap());
        let len = usize::from(u16::from_le_bytes([tail[4], tail[5]]));
        let count = usize::from(tail[6]);
        let next = record::advance(p, len, count, limit).ok_or(EINVAL)?;
        if ino != 0 {
            let name = &tail[8..8 + count];
            if name.is_empty() || name.contains(&0) || name.contains(&b'/') {
                return Err(EINVAL);
            }
            visit(ino, tail[7], name)?;
        }
        p = next;
    }
    Ok(())
}

pub(super) struct Cursor {
    base: usize,
    at: usize,
    limit: usize,
}

impl Cursor {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            base: 0,
            at: 0,
            limit,
        }
    }

    pub(super) fn push(&mut self, count: usize) -> Result<usize> {
        let (start, next) = record::place(self.at, count, self.limit).ok_or(EINVAL)?;
        if start < self.at {
            self.base += BLOCK_SIZE
        }
        self.at = next;
        Ok(self.base + start)
    }

    pub(super) fn blocks(&self) -> usize {
        self.base / BLOCK_SIZE + 1
    }
}

/// Each call fills a fresh block, leaving the first entry that did
/// not fit for the next call. Record placement uses the same rule as
/// the capacity cursor. The checksum writer owns the reserved trailer.
pub(super) fn encoder<'a>(
    this: u32,
    parent: u32,
    entries: impl Iterator<Item = (u32, u32, &'a [u8])>,
    limit: usize,
) -> impl FnMut(&mut Block) -> Result<bool> {
    let dots = [(this, S_IFDIR, &b"."[..]), (parent, S_IFDIR, &b".."[..])];
    let mut entries = dots.into_iter().chain(entries).peekable();
    move |out| {
        let mut at = 0;
        let mut previous = 0;
        out.fill(0);
        while let Some(&(ino, kind, name)) = entries.peek() {
            if ino == 0 {
                return Err(EINVAL);
            }
            let (start, next) = record::place(at, name.len(), limit).ok_or(EINVAL)?;
            if start < at {
                return Ok(true);
            }
            if at != 0 {
                out[previous + 4..previous + 6]
                    .copy_from_slice(&((start - previous) as u16).to_le_bytes());
            }
            let record = &mut out[start..next];
            record[..4].copy_from_slice(&ino.to_le_bytes());
            record[4..6].copy_from_slice(&((limit - start) as u16).to_le_bytes());
            record[6] = name.len() as u8;
            record[7] = tag(kind)?;
            record[8..8 + name.len()].copy_from_slice(name);
            previous = start;
            at = next;
            entries.next();
        }
        if at == 0 {
            return Err(EINVAL);
        }
        Ok(false)
    }
}

#[cfg(test)]
pub(super) fn encode<'a>(
    this: u32,
    parent: u32,
    entries: impl Iterator<Item = (u32, u32, &'a [u8])>,
    limit: usize,
    out: &mut [u8],
) -> Result<usize> {
    let mut next = encoder(this, parent, entries, limit);
    for (i, block) in out.as_chunks_mut::<BLOCK_SIZE>().0.iter_mut().enumerate() {
        if !next(block)? {
            return Ok((i + 1) * BLOCK_SIZE);
        }
    }
    Err(ENOSPC)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_records_never_cross_a_block_and_fill_the_tail() {
        let mut table = [0; BLOCK_SIZE * 2];
        let name = [b'w'; 255];
        let entries = || (10..40).map(|n| (n, S_IFREG, &name[..]));
        assert_eq!(
            encode(2, 2, entries(), BLOCK_SIZE, &mut table[..BLOCK_SIZE]),
            Err(ENOSPC)
        );
        assert_eq!(encode(2, 2, entries(), BLOCK_SIZE, &mut table), Ok(8192));
        let mut ids = Vec::new();
        for b in table.as_chunks::<BLOCK_SIZE>().0 {
            decode(b, BLOCK_SIZE, |ino, t, n| {
                ids.push(ino);
                if ino > 2 {
                    assert_eq!((t, n), (1, &name[..]));
                }
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(ids, [2, 2].into_iter().chain(10..40).collect::<Vec<_>>());
    }

    #[test]
    fn streaming_consumes_each_entry_once_at_both_block_limits() {
        // Exercise more blocks than the former small-directory path,
        // including full-length names and the metadata checksum trailer.
        let long = [b'k'; 255];
        for limit in [BLOCK_SIZE, BLOCK_SIZE - 12] {
            let entries = || {
                (3..=8194u32).map(|ino| {
                    let len = if ino % 3 == 0 {
                        255
                    } else {
                        1 + ino as usize % 255
                    };
                    (ino, S_IFREG, &long[..len])
                })
            };
            let mut packed = Cursor::new(limit);
            for len in [1, 2]
                .into_iter()
                .chain(entries().map(|entry| entry.2.len()))
            {
                packed.push(len).unwrap();
            }
            let mut next = encoder(2, 2, entries(), limit);
            let mut expected = [(2, &b"."[..]), (2, &b".."[..])]
                .into_iter()
                .chain(entries().map(|(ino, _, name)| (ino, name)));
            let mut block = [0xa5; BLOCK_SIZE];
            for n in 1..=packed.blocks() {
                block.fill(0xa5);
                assert_eq!(next(&mut block), Ok(n < packed.blocks()));
                assert!(block[limit..].iter().all(|&b| b == 0));
                decode(&block, limit, |ino, kind, name| {
                    assert_eq!(expected.next(), Some((ino, name)));
                    assert_eq!(kind, if ino == 2 { 2 } else { 1 });
                    Ok(())
                })
                .unwrap();
            }
            assert!(expected.next().is_none());
            assert_eq!(next(&mut block), Err(EINVAL));
        }
    }

    #[test]
    fn stream_rejects_invalid_records_when_they_are_reached() {
        let full = [b'x'; 255];
        let mut block = [0; BLOCK_SIZE];
        for (ino, kind, name, err) in [
            (0, S_IFREG, &full[..], EINVAL),
            (3, S_IFREG, &b""[..], EINVAL),
            (3, 0, &full[..], 95),
        ] {
            let mut next = encoder(2, 2, [(ino, kind, name)].into_iter(), BLOCK_SIZE);
            assert_eq!(next(&mut block), Err(err));
        }
        // The entry that rolls over is kept until its new block is emitted.
        let entries = (3..18)
            .map(|ino| (ino, S_IFREG, &full[..]))
            .chain([(18, 0, &full[..])]);
        let mut next = encoder(2, 2, entries, BLOCK_SIZE);
        assert_eq!(next(&mut block), Ok(true));
        assert_eq!(next(&mut block), Err(95));
    }

    #[test]
    fn deleted_entry_is_ignored_and_invalid_record_lengths_fail() {
        let mut b = [0; BLOCK_SIZE];
        b[4..6].copy_from_slice(&(BLOCK_SIZE as u16).to_le_bytes());
        decode(&b, BLOCK_SIZE, |_, _, _| unreachable!()).unwrap();
        for bad in [0u16, 4, 11, 4092, 4097] {
            b[4..6].copy_from_slice(&bad.to_le_bytes());
            assert_eq!(
                decode(&b, BLOCK_SIZE, |_, _, _| unreachable!()),
                Err(EINVAL)
            );
        }
    }
}
