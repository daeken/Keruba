//! Descriptor-range operations, with a split on CLOSE_RANGE_UNSHARE.
use super::{EINVAL, Kernel, fd};

const UNSHARE: u32 = 2;
const CLOEXEC: u32 = 4;

fn fd_range(first: u32, last: u32, flags: u32) -> Result<core::ops::Range<usize>, i32> {
    if first > last || flags & !(UNSHARE | CLOEXEC) != 0 {
        return Err(EINVAL);
    }
    let end = (last as usize).min(fd::MAX_FDS - 1) + 1;
    Ok((first as usize).min(end)..end)
}

impl Kernel<'_> {
    pub(super) fn close_range(&mut self, first: u32, last: u32, flags: u32) -> Result<usize, i32> {
        let range = fd_range(first, last, flags)?;
        let old = self.task().fd_table;
        if flags & UNSHARE != 0 && self.tables.refs(old) > 1 {
            let key = self.tables.vacant()?;
            let mut copy = self.files.fork(&self.tables[old])?;
            copy.set_record_owner(self.process().pid);
            self.tasks[self.current].fd_table = self.tables.put(key, copy);
            assert!(self.tables.release(old).is_none());
        }
        for slot in range {
            let fd = slot as i32;
            if self.files.getfd(self.fds(), fd).is_err() {
                continue;
            }
            if flags & CLOEXEC != 0 {
                self.files.setfd(
                    &mut self.tables[self.tasks[self.current].fd_table],
                    fd,
                    fd::FD_CLOEXEC,
                )?;
            } else {
                let _ = self.io_call(57, [slot, 0, 0, 0, 0, 0]);
            }
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn unshare_copies_a_shared_table_before_close() {
        let mut arena = [0; 4096];
        let mut k = crate::test_support::kernel(&mut arena);
        let key = k.task().fd_table;
        let fd = k
            .files
            .install(&mut k.tables[key], fd::Target::Console, 2, false)
            .unwrap();
        let sibling = k.tables.share(key);
        k.close_range(fd as u32, fd as u32, UNSHARE).unwrap();
        assert_eq!(k.files.getfd(k.fds(), fd), Err(9));
        assert_eq!(k.files.getfd(&k.tables[sibling], fd), Ok(0));
        assert_eq!(k.tables.refs(sibling), 1);
        assert_eq!(k.tables.refs(k.task().fd_table), 1);
        assert!(k.tables.release(sibling).is_some());
    }
    #[test]
    fn close_range_is_inclusive_and_bounded_even_for_uint_max() {
        assert_eq!(fd_range(1, 1, CLOEXEC), Ok(1..2));
        assert_eq!(fd_range(3, u32::MAX, UNSHARE), Ok(3..fd::MAX_FDS));
        assert!(fd_range(u32::MAX, u32::MAX, 0).unwrap().is_empty());
        assert_eq!(fd_range(9, 1, 0), Err(EINVAL));
        assert_eq!(fd_range(0, 0, 1), Err(EINVAL));
    }
}
