//! CPU 0 serializes compare-and-enqueue with wake and with the last store
//! on thread exit. A worker executing a sibling or writable alias must have
//! returned before either operation. No user pointer is borrowed on retry.
use crate::{Kernel, RETRY, memory, resources, vm::Vm};
use keruba_linux::vfs::Result;

const PRIVATE: u32 = 128;
const REALTIME: u32 = 256;
const WAIT: u32 = 0;
const WAKE: u32 = 1;
const WAIT_BITSET: u32 = 9;
const WAKE_BITSET: u32 = 10;
const AGAIN: i32 = 11;
const TIMEOUT: i32 = 110;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Identity {
    Address(resources::Key<Vm>, usize, bool),
    #[cfg(keruba_shared)]
    Backing(memory::SharedWord),
}

#[derive(Clone, Copy)]
struct Deadline {
    nanos: u64,
    realtime: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Wait {
    identity: Identity,
    sequence: u64,
    bits: u32,
    deadline: Option<Deadline>,
    restartable: bool,
    result: Option<Result<usize>>,
}

impl Wait {
    fn expire(&mut self, now: u64, offset: u64) {
        if self.result.is_none()
            && let Some(deadline) = self.deadline
        {
            let clock = if deadline.realtime {
                now.saturating_add(offset)
            } else {
                now
            };
            if clock >= deadline.nanos {
                self.result = Some(Err(TIMEOUT));
            }
        }
    }
}

fn operation(address: usize, flags: u32, bits: u32) -> Result<u32> {
    let op = flags & !(PRIVATE | REALTIME);
    if !matches!(op, WAIT | WAKE | WAIT_BITSET | WAKE_BITSET)
        || flags & REALTIME != 0 && op != WAIT_BITSET
    {
        return Err(38);
    }
    if address & 3 != 0 || matches!(op, WAIT_BITSET | WAKE_BITSET) && bits == 0 {
        return Err(22);
    }
    Ok(op)
}

impl Kernel<'_> {
    fn identity(&self, mm: resources::Key<Vm>, address: usize, private: bool) -> Identity {
        #[cfg(keruba_shared)]
        if !private && let Some(word) = self.memory.shared_word(self.spaces[mm].space(), address) {
            return Identity::Backing(word);
        }
        Identity::Address(mm, address, private)
    }

    /// Pick in enrollment order, even when a low task slot was just reused.
    /// Marking the result immediately removes the waiter from future wakes.
    fn wake(&mut self, identity: Identity, bits: u32, count: usize) -> usize {
        let now = memory::nanos();
        for wait in self
            .tasks
            .iter_mut()
            .filter_map(|t| t.pending.futex.as_mut())
        {
            wait.expire(now, self.realtime_offset);
        }
        let mut delivered = 0;
        while delivered < count {
            let Some(wait) = self
                .tasks
                .iter_mut()
                .filter_map(|t| t.pending.futex.as_mut())
                .filter(|w| w.result.is_none() && w.identity == identity && w.bits & bits != 0)
                .min_by_key(|w| w.sequence)
            else {
                break;
            };
            wait.result = Some(Ok(0));
            delivered += 1;
        }
        delivered
    }

    pub(crate) fn futex_completed(&mut self) -> bool {
        let Some(wait) = &mut self.tasks[self.current].pending.futex else {
            return false;
        };
        wait.expire(memory::nanos(), self.realtime_offset);
        wait.result.is_some()
    }

    /// A caught signal removes the enrollment. Untimed waits and waits with
    /// an absolute deadline may re-enter at the original syscall instruction.
    pub(crate) fn cancel_futex(&mut self) -> bool {
        self.task_mut()
            .pending
            .futex
            .take()
            .is_some_and(|w| w.restartable)
    }

    pub(crate) fn clear_child_tid(&mut self, i: usize, address: usize) {
        let mm = self.tasks[i].mm;
        if address == 0 {
            return;
        }
        let space = self.spaces[mm].space();
        if self
            .memory
            .write(space, address, &0u32.to_le_bytes())
            .is_ok()
            && address & 3 == 0
        {
            // Linux uses the non-private key here, including for glibc's
            // join word in an otherwise private TLS allocation.
            let identity = self.identity(mm, address, false);
            self.wake(identity, u32::MAX, 1);
        }
    }

    pub(crate) fn futex(&mut self, a: [usize; 6]) -> Result<usize> {
        if self.task().pending.futex.is_some() {
            if !self.futex_completed() {
                return Err(RETRY);
            }
            return self
                .task_mut()
                .pending
                .futex
                .take()
                .unwrap()
                .result
                .unwrap();
        }
        let [address, flags, value, timeout, _, mask] = a;
        let flags = flags as u32;
        let op = operation(address, flags, mask as u32)?;
        let bits = if matches!(op, WAIT_BITSET | WAKE_BITSET) {
            mask as u32
        } else {
            u32::MAX
        };
        let mut word = [0; 4];
        self.copyin(address, &mut word)?;
        let identity = self.identity(self.task().mm, address, flags & PRIVATE != 0);
        if matches!(op, WAKE | WAKE_BITSET) {
            // Linux tests the limit after removing the first matching waiter.
            return Ok(self.wake(identity, bits, (value as i32).max(1) as usize));
        }
        let deadline = if timeout != 0 {
            let nanos = self.read_timespec(timeout)?;
            Some(Deadline {
                nanos: if op == WAIT {
                    memory::nanos().saturating_add(nanos)
                } else {
                    nanos
                },
                realtime: flags & REALTIME != 0,
            })
        } else {
            None
        };
        if u32::from_le_bytes(word) != value as u32 {
            return Err(AGAIN);
        }
        let sequence = self.futex_seq.checked_add(1).ok_or(AGAIN)?;
        let mut wait = Wait {
            identity,
            sequence,
            bits,
            deadline,
            restartable: timeout == 0 || op == WAIT_BITSET,
            result: None,
        };
        wait.expire(memory::nanos(), self.realtime_offset);
        if let Some(done) = wait.result {
            return done;
        }
        self.futex_seq = sequence;
        self.task_mut().pending.futex = Some(wait);
        Err(RETRY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert!(k.cancel_futex());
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
        k.clear_child_tid(1, USER);
        k.current = 0;
        let mut tid = [1; 4];
        k.copyin(USER, &mut tid).unwrap();
        assert_eq!(tid, [0; 4]);
        assert_eq!(k.futex(wait), Ok(0));
        assert_eq!(k.futex(wait), Err(AGAIN));
    }
}
