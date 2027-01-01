//! Descriptor-table splits by unshare and CLOSE_RANGE_UNSHARE.
use super::{EINVAL, ENOSYS, Kernel, fd};
use crate::process::CLONE_FILES;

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
    pub(super) fn unshare(&mut self, flags: usize) -> Result<usize, i32> {
        // Bits accepted by check_unshare_flags in the 6.12 ABI. Preserve
        // ENOSYS for unimplemented kinds of sharing. Validate the entire
        // request before changing the caller's table.
        const KNOWN: usize = 0x7e07_0f80;
        if flags & !KNOWN != 0 {
            return Err(EINVAL);
        }
        if flags & !CLONE_FILES != 0 {
            return Err(ENOSYS);
        }
        if flags & CLONE_FILES != 0 {
            self.unshare_files()?;
        }
        Ok(0)
    }

    pub(crate) fn unshare_files(&mut self) -> Result<(), i32> {
        let old = self.task().fd_table;
        if self.tables.users(&self.tasks, self.current) > 1 {
            let fresh = self.tables.vacant()?;
            let mut prepared = Some(self.files.fork(&self.tables[old])?);
            // The checked transition binds the copy's independent lock
            // owner and releases just our old reference. CPU 0 owns
            // both pools throughout admission and publication.
            assert!(crate::resources::commit_private_files(
                &mut self.tables,
                &mut self.tasks,
                self.current,
                fresh,
                &mut prepared,
            ));
        }
        Ok(())
    }

    pub(super) fn close_range(&mut self, first: u32, last: u32, flags: u32) -> Result<usize, i32> {
        let range = fd_range(first, last, flags)?;
        if flags & UNSHARE != 0 {
            self.unshare_files()?;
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
            .install(
                &mut k.tables[key],
                fd::FileLimit::INITIAL,
                fd::Target::Console,
                2,
                false,
            )
            .unwrap();
        use crate::test_support::USER;
        let clone = [0x3d0f00, USER + 4096, USER + 64, USER + 128, USER + 68, 0];
        assert_eq!(k.process_call(220, clone), Ok(2));
        let sibling = k.tasks[1].fd_table;
        assert!(sibling == key);
        k.close_range(fd as u32, fd as u32, UNSHARE).unwrap();
        assert_eq!(k.files.getfd(k.fds(), fd), Err(9));
        assert_eq!(k.files.getfd(&k.tables[sibling], fd), Ok(0));
        assert_eq!(k.tables.refs(sibling), 1);
        assert_eq!(k.tables.refs(k.task().fd_table), 1);
        assert_eq!(k.spaces.users(&k.tasks, 1), 2);
        k.drain_tasks();
        k.memory.assert_drained();
        k.fs.assert_drained();
    }
    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn unshare_checks_table_owners_before_copy_or_close() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let mut arena = [0; 4096];
        let mut k = crate::test_support::kernel(&mut arena);
        let key = k.task().fd_table;
        let fd = k
            .files
            .install(
                &mut k.tables[key],
                fd::FileLimit::INITIAL,
                fd::Target::Console,
                2,
                false,
            )
            .unwrap();
        let extra = k.tables.share(key);
        let free = k.tables.vacant().unwrap();
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                k.close_range(fd as u32, fd as u32, UNSHARE)
            }))
            .is_err()
        );
        assert!(k.task().fd_table == key && k.tables.vacant().unwrap() == free);
        assert_eq!(k.files.getfd(k.fds(), fd), Ok(0));
        assert!(k.tables.release(extra).is_none());
        k.close_range(fd as u32, fd as u32, UNSHARE).unwrap();
        assert_eq!(k.files.getfd(k.fds(), fd), Err(9));
        k.drain_tasks();
        k.memory.assert_drained();
        k.fs.assert_drained();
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
