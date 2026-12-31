//! Robust futex lists for the two native 64-bit ABIs.
//!
//! A registration is just a user address. Read the list at retirement,
//! before changing the task's TID or releasing its VM. CPU 0 has collected
//! the last slice of this space and any space with shared aliases, so the
//! checked load, owner comparison, store and wake cannot race a user write.
use super::Kernel;
use keruba_linux::vfs::Result;

pub(crate) const TID_MASK: u32 = 0x3fff_ffff;
const OWNER_DIED: u32 = 1 << 30;
const WAITERS: u32 = 1 << 31;
const HEAD_SIZE: usize = 3 * size_of::<usize>();
const LIST_LIMIT: usize = 2048;
const PI: usize = 1;

impl Kernel<'_> {
    pub(crate) fn set_robust_list(&mut self, head: usize, size: usize) -> Result<usize> {
        if size != HEAD_SIZE {
            return Err(22);
        }
        self.task_mut().robust_head = head;
        Ok(0)
    }

    pub(crate) fn get_robust_list(&mut self, tid: i32, out: usize, len: usize) -> Result<usize> {
        // The measured personality has one trusted identity. As with the
        // proc views, separate credentials would require an access check.
        let i = if tid == 0 {
            self.current
        } else {
            self.find_tid(tid).ok_or(3)?
        };
        let head = self.tasks[i].robust_head;
        self.copyout(len, &HEAD_SIZE.to_le_bytes())?;
        self.copyout(out, &head.to_le_bytes())?;
        Ok(0)
    }

    pub(crate) fn release_robust_list(&mut self, i: usize) {
        let head = core::mem::take(&mut self.tasks[i].robust_head);
        if head != 0 {
            // An unreadable or incomplete user list cannot prevent exit.
            let _ = self.walk_robust_list(i, head);
        }
    }

    fn robust_bytes<const N: usize>(&self, i: usize, address: usize) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        self.memory
            .read(self.spaces[self.tasks[i].mm].space(), address, &mut bytes)?;
        Ok(bytes)
    }

    fn walk_robust_list(&mut self, i: usize, head: usize) -> Result<()> {
        let word = |address| self.robust_bytes(i, address).map(usize::from_le_bytes);
        let mut link = word(head)?;
        let offset = word(head.checked_add(8).ok_or(14)?)? as isize;
        let pending = word(head.checked_add(16).ok_or(14)?)?;
        for _ in 0..LIST_LIMIT {
            let node = link & !PI;
            if node == head {
                break;
            }
            // Fetch the successor before touching the lock word. A pending
            // operation may already be linked. Process it exactly once, last.
            let next = self.robust_bytes(i, node).map(usize::from_le_bytes);
            if node != pending & !PI {
                self.release_owner(i, link, offset, false)?;
            }
            link = next?;
        }
        if pending & !PI != 0 {
            self.release_owner(i, pending, offset, true)?;
        }
        Ok(())
    }

    fn release_owner(&mut self, i: usize, link: usize, offset: isize, pending: bool) -> Result<()> {
        let address = (link & !PI).checked_add_signed(offset).ok_or(14)?;
        if !address.is_multiple_of(4) {
            return Err(22);
        }
        let mm = self.tasks[i].mm;
        let old = u32::from_le_bytes(self.robust_bytes(i, address)?);
        let owner = old & TID_MASK;
        let waiting = old & WAITERS != 0;
        let wake = if owner == self.tasks[i].tid as u32 {
            let abandoned = (old & WAITERS) | OWNER_DIED;
            self.memory
                .write(self.spaces[mm].space(), address, &abandoned.to_le_bytes())?;
            waiting
        } else {
            // The task may have released the lock but not yet sent the
            // wake. Never overwrite a different owner's word.
            pending && (owner == 0 || !waiting)
        };
        // Robust glibc locks use the non-private key, including within
        // a process. Priority-inheritance futex operations are unsupported.
        if wake && link & PI == 0 {
            self.wake(self.identity(mm, address, false), u32::MAX, 1);
        }
        Ok(())
    }
}
