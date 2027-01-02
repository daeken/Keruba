//! CPU 0 serializes compare-and-enqueue with wake and with the last store
//! on thread exit. A worker executing a sibling or writable alias must have
//! returned before either operation. No user pointer is borrowed on retry.
use crate::{Kernel, RETRY, memory, resources, vm::Vm};
use arguments::{apply, prepare, typed_request};
use enrollment::resume;
use keruba_linux::vfs::Result;

#[macro_use]
mod typed_map;
#[macro_use]
mod wake_op;
mod arguments;
mod enrollment;
#[macro_use]
mod entry;
mod owner;
pub(crate) mod pi;
#[cfg(test)]
mod requeue;
mod robust;
#[macro_use]
mod transfer;
mod selection;
mod typed;

use enrollment::{Clock, Request, enroll, expire};
pub(crate) use enrollment::{Wait, cancel};
pub(crate) use owner::reserve_tid;
use selection::{transfer, wake};

#[cfg(test)]
use arguments::*;
const AGAIN: i32 = 11;
const TIMEOUT: i32 = 110;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Identity {
    Address(resources::Key<Vm>, usize, bool),
    Backing(memory::SharedWord),
}

impl Clock {
    fn sample(offset: u64) -> Self {
        Self {
            monotonic: memory::nanos(),
            offset,
        }
    }
}

impl arguments::Inputs for Kernel<'_> {
    fn word(&mut self, address: usize) -> Result<u32> {
        let mut bytes = [0; 4];
        self.copyin(address, &mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn store(&mut self, address: usize, value: u32) -> Result<()> {
        self.copyout(address, &value.to_le_bytes())
    }

    fn timespec(&mut self, address: usize) -> Result<u64> {
        self.read_timespec(address)
    }

    // Both supported ABIs use little-endian 24-byte futex_waitv records.
    fn descriptor(&mut self, address: usize) -> Result<arguments::Descriptor> {
        let mut bytes = [0; 24];
        self.copyin(address, &mut bytes)?;
        Ok(arguments::Descriptor {
            value: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
            address: u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize,
            flags: u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
            reserved: u32::from_le_bytes(bytes[20..].try_into().unwrap()),
        })
    }

    fn key(&self, address: usize, private: bool) -> Identity {
        self.identity(self.task().mm, address, private)
    }
}

impl owner::TidOps for Kernel<'_> {
    fn store_tid(&mut self, address: usize, value: u32) -> bool {
        self.copyout(address, &value.to_le_bytes()).is_ok()
    }

    fn readable_shared_tid(&self, address: usize) -> bool {
        self.memory.check(self.space(), address, 4, false).is_ok()
            && self.memory.shared_word(self.space(), address).is_some()
    }

    fn wake_tid(&mut self, address: usize, private: bool, bits: u32, count: usize) {
        let key = self.identity(self.task().mm, address, private);
        self.wake(key, bits, count);
    }
}

macro_rules! native_entry {
    (fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        fn $name($($args)*) -> $ret $body
    };
}

macro_rules! reader {
    ($k:ident) => {
        $k
    };
}

entry_source!(native_entry, reader);

impl Kernel<'_> {
    fn identity(&self, mm: resources::Key<Vm>, address: usize, private: bool) -> Identity {
        if !private && let Some(word) = self.memory.shared_word(self.spaces[mm].space(), address) {
            return Identity::Backing(word);
        }
        Identity::Address(mm, address, private)
    }

    /// Pick in enrollment order, even when a low task slot was just reused.
    /// Marking the result immediately removes the waiter from future wakes.
    fn wake(&mut self, identity: Identity, bits: u32, count: usize) -> usize {
        let now = Clock::sample(self.realtime_offset);
        selection::wake(&mut self.tasks, identity, bits, count, now)
    }

    pub(crate) fn futex_completed(&mut self) -> bool {
        if pi::completed(self) {
            return true;
        }
        let Some(wait) = &mut self.tasks[self.current].pending.futex else {
            return false;
        };
        expire(wait, Clock::sample(self.realtime_offset));
        wait.result.is_some()
    }

    pub(crate) fn clear_child_tid(&mut self, i: usize) {
        // The caller retires itself or a sibling on its own resident root.
        let mm = self.tasks[i].mm;
        assert!(self.task().mm == mm);
        let owners = self.spaces.users(&self.tasks, i);
        let address = core::mem::take(&mut self.tasks[i].clear_tid);
        owner::clear_tid(self, address, owners);
    }

    fn futex_clock(&self) -> Clock {
        Clock::sample(self.realtime_offset)
    }

    pub(crate) fn futex(&mut self, a: [usize; 6]) -> Result<usize> {
        if self.task().pending.futex.is_none()
            && (self.task().pending.pi.is_some() || pi::handles(a[1] as u32))
        {
            return pi::enter(self, a);
        }
        enter(self, a, memory::USER_LIMIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn wake_op_updates_once_and_same_queue_consumes_distinct_waiters() {
        use crate::test_support::{USER, kernel};
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let mm = k.task().mm;
        let wait = [USER, (PRIVATE | WAIT) as usize, 0, 0, 0, 0];
        for i in [2, 1] {
            k.tasks[i].mm = k.spaces.share(mm);
            k.current = i;
            assert_eq!(k.futex(wait), Err(RETRY));
        }
        k.current = 0;
        let last = k.futex_seq;
        // ADD one, then test whether the original value was zero.
        let op = [
            USER,
            (PRIVATE | WAKE_OP) as usize,
            0,
            1,
            USER,
            (1 << 28) | (1 << 12),
        ];
        assert_eq!(k.futex(op), Ok(2));
        for i in [1, 2] {
            k.current = i;
            assert_eq!(k.futex(op), Ok(0));
            assert!(k.tasks[i].pending.futex.is_none());
        }
        k.current = 0;
        let mut bytes = [0; 4];
        k.copyin(USER, &mut bytes).unwrap();
        assert_eq!(u32::from_le_bytes(bytes), 1);
        assert_eq!(k.futex_seq, last);
        for _ in 0..2 {
            assert!(k.spaces.release(mm).is_none());
        }
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn saved_wait_takes_precedence_over_fresh_wake_arguments() {
        use crate::test_support::{USER, kernel};
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let mm = k.task().mm;
        k.tasks[1].mm = k.spaces.share(mm);
        k.tasks[2].mm = k.spaces.share(mm);
        let wait = [USER, (WAIT | PRIVATE) as usize, 0, 0, 0, 0];
        let wake = [USER, (WAKE | PRIVATE) as usize, 1, 0, 0, 0];
        for i in [1, 0] {
            k.current = i;
            assert_eq!(k.futex(wait), Err(RETRY));
        }
        let last = k.futex_seq;

        // A retry is about the saved call. Neither a pending nor an
        // already woken caller may start a new operation on this turn.
        assert_eq!(k.futex(wake), Err(RETRY));
        k.current = 2;
        assert_eq!(k.futex(wake), Ok(1));
        k.current = 1;
        assert_eq!(k.futex(wake), Ok(0));
        assert!(k.tasks[1].pending.futex.is_none());
        k.current = 0;
        assert_eq!(k.futex(wake), Err(RETRY));
        k.current = 2;
        assert_eq!(k.futex(wake), Ok(1));
        k.current = 0;
        assert_eq!(k.futex(wait), Ok(0));
        assert_eq!(k.futex_seq, last);
        assert!(k.tasks[0].pending.futex.is_none());
        for _ in 0..2 {
            assert!(k.spaces.release(mm).is_none());
        }
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn wait_copies_the_timeout_before_testing_the_address_and_mask() {
        use crate::test_support::{USER, kernel};
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let inaccessible = memory::USER_LIMIT;
        let timeout = USER + 8;
        k.copyout(timeout, &(-1i64).to_ne_bytes()).unwrap();
        for cmd in [WAIT, WAIT_BITSET] {
            let flags = (cmd | PRIVATE) as usize;
            assert_eq!(k.futex([inaccessible, flags, 1, timeout, 0, 1]), Err(22));
            assert_eq!(k.futex([USER + 1, flags, 1, inaccessible, 0, 1]), Err(14));
            assert_eq!(k.futex([USER, flags, 1, inaccessible, 0, 0]), Err(14));
            assert!(k.task().pending.futex.is_none());
            assert_eq!(k.futex_seq, 0);
        }
    }

    #[test]
    fn wait_alignment_masks_and_clocks() {
        assert_eq!(operation(4, PRIVATE | WAKE, 0), Ok(WAKE));
        assert_eq!(operation(7, PRIVATE | WAIT, 0), Err(22));
        assert_eq!(operation(8, PRIVATE | WAKE_BITSET, 0), Err(22));
        assert_eq!(
            operation(8, PRIVATE | WAIT_BITSET | REALTIME, 1),
            Ok(WAIT_BITSET)
        );
        assert_eq!(operation(8, WAKE, 0), Ok(WAKE));
        assert_eq!(operation(8, PRIVATE | WAIT | REALTIME, 1), Err(38));
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn private_wake_uses_the_vm_and_address_without_reading_a_protected_word() {
        use crate::test_support::{USER, kernel};
        use keruba_linux::layout::PAGE;
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let vm = k.task().mm;
        k.tasks[1].mm = k.spaces.share(vm);
        let wait = [USER, (WAIT_BITSET | PRIVATE) as usize, 0, 0, 0, 4];
        assert_eq!(k.futex(wait), Err(RETRY));
        k.current = 1;
        assert_eq!(k.vm_call(226, [USER, PAGE, 0, 0, 0, 0]), Ok(0));
        let wake = |flags, bits| [USER, flags as usize, 1, 0, 0, bits];
        assert_eq!(k.futex(wait), Err(14));
        assert_eq!(k.futex(wake(WAKE, 0)), Err(14));
        assert_eq!(k.futex(wake(WAKE_BITSET, 4)), Err(14));
        assert_eq!(k.futex(wake(WAKE_BITSET | PRIVATE, 0)), Err(22));
        assert_eq!(k.futex(wake(WAKE_BITSET | PRIVATE, 2)), Ok(0));
        assert_eq!(k.futex(wake(WAKE_BITSET | PRIVATE, 4)), Ok(1));
        assert_eq!(k.futex(wake(WAKE | PRIVATE, 0)), Ok(0));
        assert_eq!(k.vm_call(226, [USER, PAGE, 3, 0, 0, 0]), Ok(0));
        k.current = 0;
        assert_eq!(k.futex(wait), Ok(0));
        assert!(k.spaces.release(vm).is_none());
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn private_wake_keeps_address_checks_and_wakes_a_requeued_waiter() {
        use crate::test_support::{USER, kernel};
        use keruba_linux::layout::PAGE;
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let vm = k.task().mm;
        k.tasks[1].mm = k.spaces.share(vm);
        let wait = [USER, (WAIT | PRIVATE) as usize, 0, 0, 0, 0];
        assert_eq!(k.futex(wait), Err(RETRY));
        k.current = 1;
        let target = USER + PAGE;
        let wake = |address| [address, (WAKE | PRIVATE) as usize, 1, 0, 0, 0];
        assert_eq!(
            k.futex([USER, (REQUEUE | PRIVATE) as usize, 0, 1, target, 0]),
            Ok(1)
        );
        assert_eq!(k.futex(wake(target + 2)), Err(22));
        assert_eq!(k.futex(wake(memory::USER_LIMIT)), Err(14));
        assert_eq!(k.futex(wake(USER)), Ok(0));
        assert_eq!(k.futex(wake(memory::USER_LIMIT - 4)), Ok(0));
        assert_eq!(k.futex(wake(target)), Ok(1));
        assert_eq!(k.futex(wake(target)), Ok(0));
        k.current = 0;
        assert_eq!(k.futex(wait), Ok(0));
        assert!(k.spaces.release(vm).is_none());
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn fifo_masked_wakes_do_not_recheck_the_word_or_count_a_waiter_twice() {
        use crate::test_support::{USER, kernel};
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let vm = k.task().mm;
        for i in [3, 1, 2] {
            k.tasks[i].mm = k.spaces.share(vm);
            k.current = i;
            let bits = if i == 1 { 2 } else { 1 };
            assert_eq!(
                k.futex([USER, (WAIT_BITSET | PRIVATE) as usize, 0, 0, 0, bits]),
                Err(RETRY)
            );
        }
        k.current = 0;
        k.copyout(USER, &43u32.to_le_bytes()).unwrap();
        let wake = |n, mask| [USER, (WAKE_BITSET | PRIVATE) as usize, n, 0, 0, mask];
        assert_eq!(k.futex([USER, WAKE as usize, 5, 0, 0, 0]), Ok(0));
        assert_eq!(k.futex(wake(1, 1)), Ok(1));
        assert!(k.tasks[3].pending.futex.unwrap().result.is_some());
        assert_eq!(k.futex(wake(4, 1)), Ok(1));
        assert_eq!(k.futex(wake(4, 1)), Ok(0));
        assert_eq!(k.futex(wake(4, 2)), Ok(1));
        for i in [1, 2, 3] {
            k.current = i;
            let args = [USER, (WAIT_BITSET | PRIVATE) as usize, 0, 0, 0, 3];
            assert_eq!(k.futex(args), Ok(0));
            assert_eq!(k.futex(args), Err(AGAIN));
            assert!(k.tasks[i].pending.futex.is_none());
            assert!(k.spaces.release(vm).is_none());
        }
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn timeout_and_interruption_remove_enrollment_before_the_next_wake() {
        use crate::test_support::{USER, kernel};
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        k.tasks[1].mm = k.spaces.share(k.task().mm);
        let args = [USER, (WAIT_BITSET | REALTIME) as usize, 0, USER + 16, 0, 3];
        k.copyout(USER + 16, &2u64.to_le_bytes()).unwrap();
        assert_eq!(k.futex(args), Err(RETRY));
        k.realtime_offset = 2_000_000_000;
        k.current = 1;
        let wake = [USER, WAKE as usize, 1, 0, 0, 0];
        assert_eq!(k.futex(wake), Ok(0));
        k.current = 0;
        assert_eq!(k.futex(args), Err(TIMEOUT));
        assert_eq!(k.futex(args), Err(TIMEOUT));
        assert!(k.task().pending.futex.is_none());
        assert_eq!(k.futex([USER, WAIT as usize, 0, 0, 0, 0]), Err(RETRY));
        assert!(cancel(&mut k.task_mut().pending.futex));
        k.current = 1;
        assert_eq!(k.futex(wake), Ok(0));
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn clearing_child_tid_publishes_zero_and_wakes_the_shared_join_key_only() {
        use crate::test_support::{USER, kernel};
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        k.tasks[1].mm = k.spaces.share(k.task().mm);
        k.copyout(USER, &17u32.to_le_bytes()).unwrap();
        let wait = [USER, WAIT as usize, 17, 0, 0, 0];
        assert_eq!(k.futex(wait), Err(RETRY));
        k.current = 1;
        k.tasks[1].clear_tid = USER;
        k.clear_child_tid(1);
        assert_eq!(k.tasks[1].clear_tid, 0);
        k.current = 0;
        let mut tid = [1; 4];
        k.copyin(USER, &mut tid).unwrap();
        assert_eq!(tid, [0; 4]);
        assert_eq!(k.futex(wait), Ok(0));
        assert_eq!(k.futex(wait), Err(AGAIN));
    }
}
