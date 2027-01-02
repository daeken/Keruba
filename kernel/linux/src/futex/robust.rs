//! Robust futex lists for the two native 64-bit ABIs.
//!
//! A registration is just a user address. Read the list at retirement,
//! before changing the task's TID or releasing its VM. CPU 0 has collected
//! the last slice of this space and any space with shared aliases, so the
//! checked load, owner comparison, store and wake cannot race a user write.
use super::{
    Kernel,
    owner::{LockOps, retire_list},
};
use keruba_linux::vfs::Result;

const HEAD_SIZE: usize = 3 * size_of::<usize>();
const _: () = assert!(size_of::<usize>() == 8);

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
        let tid = self.tasks[i].tid as u32;
        // An unreadable or incomplete user list cannot prevent exit.
        self.tasks[i].pending.pi = None;
        let _ = retire_list(self, i, tid, head);
        super::pi::retired(self, tid as i32);
    }

    fn robust_bytes<const N: usize>(&self, i: usize, address: usize) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        self.memory
            .read(self.spaces[self.tasks[i].mm].space(), address, &mut bytes)?;
        Ok(bytes)
    }
}

impl LockOps for Kernel<'_> {
    fn read_link(&mut self, slot: usize, address: usize) -> Result<usize> {
        self.robust_bytes(slot, address).map(usize::from_le_bytes)
    }

    fn read_lock(&mut self, slot: usize, address: usize) -> Result<u32> {
        self.robust_bytes(slot, address).map(u32::from_le_bytes)
    }

    fn write_lock(&mut self, slot: usize, address: usize, value: u32) -> Result<()> {
        let mm = self.tasks[slot].mm;
        self.memory
            .write(self.spaces[mm].space(), address, &value.to_le_bytes())?;
        super::pi::abandoned(self, slot, address, value)
    }

    fn wake_lock(&mut self, slot: usize, address: usize, private: bool, bits: u32, count: usize) {
        self.wake(
            self.identity(self.tasks[slot].mm, address, private),
            bits,
            count,
        );
    }
}
