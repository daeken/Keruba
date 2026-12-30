//! Classic ext4_dir_entry_2 records. The filetype feature is mandatory.
//! Check every block independently. The last record consumes the tail.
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
    mut visit: impl FnMut(u32, u8, &[u8]) -> Result<()>,
) -> Result<()> {
    let mut p = 0;
    while p < BLOCK_SIZE {
        let tail = &block[p..];
        if tail.len() < 8 {
            return Err(EINVAL);
        }
        let ino = u32::from_le_bytes(tail[0..4].try_into().unwrap());
        let len = usize::from(u16::from_le_bytes([tail[4], tail[5]]));
        let count = usize::from(tail[6]);
        if len < 8 + count || !len.is_multiple_of(4) || len > tail.len() {
            return Err(EINVAL);
        }
        if ino != 0 {
            let name = &tail[8..8 + count];
            if name.is_empty() || name.contains(&0) || name.contains(&b'/') {
                return Err(EINVAL);
            }
            visit(ino, tail[7], name)?;
        }
        p += len;
    }
    Ok(())
}

pub(super) fn encode<'a>(
    this: u32,
    parent: u32,
    entries: impl Iterator<Item = (u32, u32, &'a [u8])>,
    out: &mut [u8],
) -> Result<usize> {
    let mut cursor = 0usize;
    let mut previous = 0usize;
    let dots = [(this, S_IFDIR, &b"."[..]), (parent, S_IFDIR, &b".."[..])];
    for (ino, kind, name) in dots.into_iter().chain(entries) {
        let need = (8 + name.len()).next_multiple_of(4);
        if ino == 0 || !(1..=255).contains(&name.len()) {
            return Err(EINVAL);
        }
        if cursor % BLOCK_SIZE + need > BLOCK_SIZE {
            let next = cursor.next_multiple_of(BLOCK_SIZE);
            out[cursor..next].fill(0);
            cursor = next;
        }
        let end = (cursor + need).next_multiple_of(BLOCK_SIZE);
        if end > out.len() {
            return Err(ENOSPC);
        }
        if cursor != 0 {
            let rec_len = (cursor - previous) as u16;
            out[previous + 4..previous + 6].copy_from_slice(&rec_len.to_le_bytes());
        }
        let record = &mut out[cursor..cursor + need];
        record.fill(0);
        record[..4].copy_from_slice(&ino.to_le_bytes());
        record[4..6].copy_from_slice(&((end - cursor) as u16).to_le_bytes());
        record[6] = name.len() as u8;
        record[7] = tag(kind)?;
        record[8..8 + name.len()].copy_from_slice(name);
        previous = cursor;
        cursor += need;
    }
    let used = cursor.next_multiple_of(BLOCK_SIZE);
    out[cursor..used].fill(0);
    Ok(used)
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
            encode(2, 2, entries(), &mut table[..BLOCK_SIZE]),
            Err(ENOSPC)
        );
        assert_eq!(encode(2, 2, entries(), &mut table), Ok(8192));
        let mut ids = Vec::new();
        for b in table.chunks_exact(BLOCK_SIZE) {
            decode(b.try_into().unwrap(), |ino, t, n| {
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
        decode(&b, |_, _, _| unreachable!()).unwrap();
        for bad in [0u16, 4, 11, 4092, 4097] {
            b[4..6].copy_from_slice(&bad.to_le_bytes());
            assert_eq!(decode(&b, |_, _, _| unreachable!()), Err(EINVAL));
        }
    }
}
