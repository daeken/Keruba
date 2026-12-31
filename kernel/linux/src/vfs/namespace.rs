//! Index regular directory slots by parent while preserving their order.
//! The slot number remains the position reported by getdents.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct SlotLinks {
    before: u16,
    after: u16,
}

impl SlotLinks {
    pub(super) const EMPTY: Self = Self {
        before: 0,
        after: 0,
    };
}

// Links are one-based so all-zero storage starts with empty lists. In the
// parent part of the table, before/after are the last/first child slots.
pub(super) const SLOTS: usize = MAX_DIRENTS + MAX_INODES;
const _: () = assert!(MAX_DIRENTS <= u16::MAX as usize);

impl Vfs<'_> {
    pub(super) fn update_directory_slots(&mut self, slot: usize, new_parent: Option<Node>) {
        let old_parent = self.entries[slot].as_ref().map(|e| e.parent);
        if old_parent == new_parent {
            return;
        }
        let (links, parents) = self.directory_slots.split_at_mut(MAX_DIRENTS);
        if let Some(parent) = old_parent {
            let list = &mut parents[usize::from(parent.index)];
            let SlotLinks { before, after } =
                core::mem::replace(&mut links[slot], SlotLinks::EMPTY);
            if before == 0 {
                list.after = after;
            } else {
                links[usize::from(before) - 1].after = after;
            }
            if after == 0 {
                list.before = before;
            } else {
                links[usize::from(after) - 1].before = before;
            }
        }
        if let Some(parent) = new_parent {
            let list = &mut parents[usize::from(parent.index)];
            let key = (slot + 1) as u16;
            let mut before = list.before;
            // Import allocates slots in increasing order. Runtime
            // insertions may reuse a hole before existing children.
            while before > key {
                before = links[usize::from(before) - 1].before;
            }
            let after = if before == 0 {
                core::mem::replace(&mut list.after, key)
            } else {
                core::mem::replace(&mut links[usize::from(before) - 1].after, key)
            };
            if after == 0 {
                list.before = key;
            } else {
                links[usize::from(after) - 1].before = key;
            }
            links[slot] = SlotLinks { before, after };
        }
    }

    pub(super) fn indexed_entry_slots_from(
        &self,
        parent: Node,
        from: usize,
    ) -> impl Iterator<Item = usize> + '_ {
        let mut next = if from >= MAX_DIRENTS || parent.special() {
            0
        } else if from != 0
            && self.entries[from - 1]
                .as_ref()
                .is_some_and(|e| e.parent == parent)
        {
            // A cookie from the preceding getdents result resumes directly.
            self.directory_slots[from - 1].after
        } else {
            self.directory_slots[MAX_DIRENTS + usize::from(parent.index)].after
        };
        core::iter::from_fn(move || {
            while next != 0 {
                let slot = usize::from(next) - 1;
                next = self.directory_slots[slot].after;
                if slot >= from {
                    return Some(slot);
                }
            }
            None
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_resume_after_a_slot_is_reused_by_another_directory() {
        let mut ram = [0; 64];
        let mut fs = Vfs::new(&mut ram);
        let left = fs.mkdir(ROOT, b"left", 0o755, 0).unwrap();
        let right = fs.mkdir(ROOT, b"right", 0o755, 0).unwrap();
        fs.symlink(b"a", left, b"a").unwrap();
        fs.symlink(b"x", right, b"x").unwrap();
        fs.symlink(b"b", left, b"b").unwrap();
        let a = fs.next_dirent(left, 2).unwrap().unwrap();
        assert_eq!(a.name, b"a");
        let cookie = a.next;

        fs.unlink(left, b"a", false).unwrap();
        fs.symlink(b"y", right, b"y").unwrap();
        assert_eq!(fs.next_dirent(left, cookie).unwrap().unwrap().name, b"b");
        fs.rename(right, b"x", left, b"moved").unwrap();
        let moved = fs.next_dirent(left, cookie).unwrap().unwrap();
        assert_eq!(moved.name, b"moved");
        assert_eq!(
            fs.next_dirent(left, moved.next).unwrap().unwrap().name,
            b"b"
        );

        fs.exchange(left, b"moved", right, b"y").unwrap();
        let moved = fs.lookup(left, b"moved", false).unwrap();
        assert_eq!(fs.readlink(moved), Ok(&b"y"[..]));
        let y = fs.lookup(right, b"y", false).unwrap();
        assert_eq!(fs.readlink(y), Ok(&b"x"[..]));
        for parent in [left, right] {
            for from in 0..MAX_DIRENTS {
                #[cfg(feature = "server-root")]
                if (8..MAX_DIRENTS - 8).contains(&from) {
                    continue;
                }
                let expected = fs.entries[from..MAX_DIRENTS]
                    .iter()
                    .position(|entry| entry.as_ref().is_some_and(|e| e.parent == parent))
                    .map(|slot| slot + from);
                assert_eq!(fs.regular_entry_slots_from(parent, from).next(), expected);
            }
        }
    }
}
