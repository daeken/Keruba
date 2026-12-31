//! Operations whose scope is a single task's address space or descriptor
//! table. Sharing either across concurrent tasks would require a wait queue
//! or a table split here. The child of vfork runs with its parent suspended.
use super::{CLOCK_MONOTONIC, CLOCK_REALTIME, EINVAL, ENOSYS, Kernel, RETRY, TIMER_ABSTIME, fd};

const PRIVATE: u32 = 128;
const REALTIME: u32 = 256;
const WAIT: u32 = 0;
const WAKE: u32 = 1;
const WAIT_BITSET: u32 = 9;
const WAKE_BITSET: u32 = 10;
const UNSHARE: u32 = 2;
const CLOEXEC: u32 = 4;

fn futex_op(addr: usize, flags: u32, mask: u32) -> Result<u32, i32> {
    let op = flags & !(PRIVATE | REALTIME);
    if flags & PRIVATE == 0
        || !matches!(op, WAIT | WAKE | WAIT_BITSET | WAKE_BITSET)
        || flags & REALTIME != 0 && op != WAIT_BITSET
    {
        return Err(ENOSYS);
    }
    if addr & 3 != 0 || matches!(op, WAIT_BITSET | WAKE_BITSET) && mask == 0 {
        return Err(EINVAL);
    }
    Ok(op)
}

fn fd_range(first: u32, last: u32, flags: u32) -> Result<core::ops::Range<usize>, i32> {
    if first > last || flags & !(UNSHARE | CLOEXEC) != 0 {
        return Err(EINVAL);
    }
    let end = (last as usize).min(fd::MAX_FDS - 1) + 1;
    Ok((first as usize).min(end)..end)
}

impl Kernel<'_> {
    pub(super) fn local_futex(&mut self, a: [usize; 6]) -> Result<usize, i32> {
        let flags = a[1] as u32;
        let op = futex_op(a[0], flags, a[5] as u32)?;
        let mut word = [0; 4];
        self.copyin(a[0], &mut word)?;
        if matches!(op, WAKE | WAKE_BITSET) {
            // No other runnable task can hold a private wait on this mm.
            return Ok(0);
        }
        if u32::from_le_bytes(word) != a[2] as u32 {
            return Err(11); // EAGAIN
        }
        if a[3] == 0 {
            return Err(RETRY);
        }
        let clock = if flags & REALTIME != 0 {
            CLOCK_REALTIME
        } else {
            CLOCK_MONOTONIC
        };
        let how = if op == WAIT_BITSET { TIMER_ABSTIME } else { 0 };
        self.nanosleep(clock, how, a[3])?;
        Err(110) // ETIMEDOUT
    }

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
    #[test]
    fn private_waits_check_alignment_bitset_and_timeout_clock() {
        assert_eq!(futex_op(4, PRIVATE | WAKE, 0), Ok(WAKE));
        assert_eq!(futex_op(7, PRIVATE | WAIT, 0), Err(EINVAL));
        assert_eq!(futex_op(8, PRIVATE | WAKE_BITSET, 0), Err(EINVAL));
        assert_eq!(
            futex_op(8, PRIVATE | WAIT_BITSET | REALTIME, 1),
            Ok(WAIT_BITSET)
        );
        assert_eq!(futex_op(8, WAKE, 0), Err(ENOSYS));
        assert_eq!(futex_op(8, PRIVATE | WAIT | REALTIME, 1), Err(ENOSYS));
    }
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
