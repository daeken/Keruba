//! Classic ext4_dir_entry_2 records. The filetype feature is mandatory.
//! Check every block independently. The last record consumes the tail.
use super::record;
use super::{BLOCK_SIZE, Block, EINVAL, ENOSPC, Result, S_IFDIR, S_IFLNK, S_IFREG};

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

pub(super) fn encode<'a>(
    this: u32,
    parent: u32,
    entries: impl Iterator<Item = (u32, u32, &'a [u8])>,
    limit: usize,
    out: &mut [u8],
) -> Result<usize> {
    let mut cursor = Cursor::new(limit);
    let mut previous = 0usize;
    let dots = [(this, S_IFDIR, &b"."[..]), (parent, S_IFDIR, &b".."[..])];
    for (ino, kind, name) in dots.into_iter().chain(entries) {
        if ino == 0 {
            return Err(EINVAL);
        }
        let start = cursor.push(name.len())?;
        let end = cursor.base + BLOCK_SIZE;
        if end > out.len() {
            return Err(ENOSPC);
        }
        if start == cursor.base {
            // The checksum writer owns the reserved trailer, if present.
            out[start..end].fill(0);
        } else {
            out[previous + 4..previous + 6]
                .copy_from_slice(&((start - previous) as u16).to_le_bytes());
        }
        let record = &mut out[start..cursor.base + cursor.at];
        record[..4].copy_from_slice(&ino.to_le_bytes());
        record[4..6].copy_from_slice(&((cursor.base + limit - start) as u16).to_le_bytes());
        record[6] = name.len() as u8;
        record[7] = tag(kind)?;
        record[8..8 + name.len()].copy_from_slice(name);
        previous = start;
    }
    Ok(cursor.blocks() * BLOCK_SIZE)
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
