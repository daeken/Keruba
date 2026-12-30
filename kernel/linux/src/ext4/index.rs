//! A single HTree root pointing directly to linear leaves. The cache imports
//! all names, so it can enumerate leaves in logical file order. A directory
//! edit later repacks those names as a linear directory.
use super::{BLOCK_SIZE, Block, EIO, EOPNOTSUPP, InodeSeed, get16, get32};

const HEADER: usize = 32;
const ENTRY: usize = 8;
const TAIL: usize = 8;
const LIMIT: usize = (BLOCK_SIZE - HEADER - TAIL) / ENTRY;

pub(super) fn verify(block: &Block, ino: u32, size: u64, seed: InodeSeed) -> Result<(), i32> {
    let end = layout(block, ino, size)?;
    if !seed.verify_index(block, end) {
        return Err(EIO);
    }
    Ok(())
}

fn layout(block: &Block, ino: u32, size: u64) -> Result<usize, i32> {
    // The second dirent covers the entire remainder of the root. The
    // ordinary dirent decoder sees only dot and dotdot in this block.
    if get32(block, 0) != ino
        || get16(block, 4) != 12
        || block[6..9] != [1, 2, b'.']
        || get32(block, 12) == 0
        || usize::from(get16(block, 16)) != BLOCK_SIZE - 12
        || block[18..22] != [2, 2, b'.', b'.']
        || get32(block, 24) != 0
        || block[29] != 8
    {
        return Err(EIO);
    }
    if block[28] > 5 || block[30] != 0 || block[31] != 0 {
        return Err(EOPNOTSUPP);
    }
    let count = usize::from(get16(block, HEADER + 2));
    if usize::from(get16(block, HEADER)) != LIMIT
        || !(1..=LIMIT).contains(&count)
        || size != (count + 1) as u64 * BLOCK_SIZE as u64
    {
        return Err(EIO);
    }
    // Full coverage lets us read every logical block exactly once without
    // using hash routing for lookup or depending on the physical block order.
    let mut visited = [false; LIMIT + 1];
    let mut previous = 0;
    for i in 0..count {
        let offset = HEADER + i * ENTRY;
        let hash = if i == 0 { 0 } else { get32(block, offset) };
        let leaf = get32(block, offset + 4) as usize;
        if hash < previous || !(1..=count).contains(&leaf) || visited[leaf] {
            return Err(EIO);
        }
        previous = hash;
        visited[leaf] = true;
    }
    Ok(HEADER + count * ENTRY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext4::{put16, put32};

    fn root() -> Block {
        let mut block = [0; BLOCK_SIZE];
        put32(&mut block, 0, 17);
        put16(&mut block, 4, 12);
        block[6..9].copy_from_slice(&[1, 2, b'.']);
        put32(&mut block, 12, 2);
        put16(&mut block, 16, (BLOCK_SIZE - 12) as u16);
        block[18..22].copy_from_slice(&[2, 2, b'.', b'.']);
        block[28..30].copy_from_slice(&[1, 8]);
        put16(&mut block, 32, LIMIT as u16);
        put16(&mut block, 34, 3);
        for (i, leaf) in [2, 3, 1].into_iter().enumerate() {
            put32(&mut block, 36 + i * 8, leaf);
        }
        put32(&mut block, 40, 0x100);
        put32(&mut block, 48, 0x101);
        block
    }

    #[test]
    fn index_covers_all_leaves_even_when_logical_order_differs() {
        let root = root();
        let size = 4 * BLOCK_SIZE as u64;
        assert_eq!(layout(&root, 17, size), Ok(56));
        assert_eq!(layout(&root, 17, size - 1), Err(EIO));
        assert_eq!(layout(&root, 18, size), Err(EIO));
        for (offset, value) in [(36, 0), (44, 4), (52, 2), (48, 0xf0)] {
            let mut block = root;
            put32(&mut block, offset, value);
            assert_eq!(layout(&block, 17, size), Err(EIO));
        }
        let mut deeper = root;
        deeper[30] = 1;
        assert_eq!(layout(&deeper, 17, size), Err(EOPNOTSUPP));
    }
}
