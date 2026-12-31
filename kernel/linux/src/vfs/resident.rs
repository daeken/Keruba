//! Index the inode slots with allocated RAM extents. Summary bits let a
//! sparse working set skip whole groups of empty words and inode records.
use super::{MAX_INODES, info};

const BITS: usize = u64::BITS as usize;
const WORDS: usize = (MAX_INODES + info::SLOTS).div_ceil(BITS);
const GROUPS: usize = WORDS.div_ceil(BITS);

pub(super) struct Extents {
    words: [u64; WORDS],
    nonempty: [u64; GROUPS],
}

impl Extents {
    pub(super) const EMPTY: Self = Self {
        words: [0; WORDS],
        nonempty: [0; GROUPS],
    };

    pub(super) fn set(&mut self, index: usize, resident: bool) {
        let word_index = index / BITS;
        let bit = 1 << (index % BITS);
        let old = self.words[word_index];
        let next = if resident { old | bit } else { old & !bit };
        if old != next {
            self.words[word_index] = next;
            let summary = &mut self.nonempty[word_index / BITS];
            let word_bit = 1 << (word_index % BITS);
            if next == 0 {
                *summary &= !word_bit;
            } else {
                *summary |= word_bit;
            }
        }
    }

    pub(super) fn next_from(&self, from: usize) -> Option<usize> {
        let first = from / BITS;
        let word = self.words.get(first)? & (u64::MAX << (from % BITS));
        if word != 0 {
            return Some(first * BITS + word.trailing_zeros() as usize);
        }
        let next = first + 1;
        let initial_group = next / BITS;
        let mut mask = u64::MAX << (next % BITS);
        for (group, summary) in self.nonempty.iter().enumerate().skip(initial_group) {
            let live = summary & mask;
            if live != 0 {
                let index = group * BITS + live.trailing_zeros() as usize;
                return Some(index * BITS + self.words[index].trailing_zeros() as usize);
            }
            mask = u64::MAX;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::{OpenOptions, ROOT, Vfs, tmpfs};
    use std::vec;

    #[test]
    fn skips_empty_words_and_groups_in_slot_order() {
        let mut index = Extents::EMPTY;
        let last = MAX_INODES + info::SLOTS - 1;
        let edge = BITS * BITS;
        for slot in [last, edge + 1, edge, BITS, BITS - 1, 0] {
            index.set(slot, true);
        }
        assert_eq!(index.next_from(0), Some(0));
        assert_eq!(index.next_from(1), Some(BITS - 1));
        assert_eq!(index.next_from(BITS), Some(BITS));
        assert_eq!(index.next_from(BITS + 1), Some(edge));
        index.set(edge, false);
        assert_eq!(index.next_from(BITS + 1), Some(edge + 1));
        index.set(edge + 1, false);
        assert_eq!(index.next_from(BITS + 1), Some(last));
        index.set(last, false);
        assert_eq!(index.next_from(BITS + 1), None);
        assert_eq!(index.next_from(last + 1), None);
    }

    #[test]
    fn records_growth_shrink_and_discard_including_empty_reserved_files() {
        let mut ram = [0; 4 * crate::layout::PAGE];
        let mut fs = Vfs::new(&mut ram);
        let create = OpenOptions {
            create: true,
            write: true,
            ..OpenOptions::default()
        };
        let root_file = fs.open(ROOT, b"file", create).unwrap();
        assert_eq!(fs.resident_extent_indices().count(), 0);
        fs.write(root_file, 0, b"bytes", false).unwrap();
        assert_eq!(
            fs.resident_extent_indices().collect::<std::vec::Vec<_>>(),
            vec![usize::from(root_file.index)]
        );
        fs.truncate(root_file, 2).unwrap();
        fs.unlink(ROOT, b"file", false).unwrap();
        assert_eq!(fs.resident_extent_indices().count(), 1);
        fs.release(root_file).unwrap();
        assert_eq!(fs.resident_extent_indices().count(), 0);

        let covered = fs.mkdir(ROOT, b"mount", 0o755, 0).unwrap();
        fs.mount_tmpfs(covered, b"tmpfs", 0, tmpfs::Options::default())
            .unwrap();
        let mounted = fs.lookup(ROOT, b"mount", true).unwrap();
        let reserved = fs.open(mounted, b"reserved", create).unwrap();
        fs.fallocate_tmpfs(reserved, 1, 0, 1).unwrap();
        assert_eq!(fs.stat(reserved).unwrap().size, 0);
        assert_eq!(fs.resident_extent_indices().count(), 1);
        fs.truncate(reserved, 0).unwrap();
        assert_eq!(fs.resident_extent_indices().count(), 0);
        fs.fallocate_tmpfs(reserved, 1, 0, 1).unwrap();
        fs.release(reserved).unwrap();
        fs.symlink(b"reserved", mounted, b"link").unwrap();
        assert_eq!(fs.resident_extent_indices().count(), 2);
        fs.umount_tmpfs(mounted).unwrap();
        assert_eq!(fs.resident_extent_indices().count(), 0);
    }
}
