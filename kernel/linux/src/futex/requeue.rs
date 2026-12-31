//! Move waiters from a condition word to a lock without waking them.
//! The source comparison and all task table changes run on CPU 0. The
//! destination is another wait key, never a word for the kernel to update.

use super::{AGAIN, CMP_REQUEUE, Clock, Identity, Kernel, PRIVATE, selection};
use crate::{TASKS, Task, memory};
use keruba_linux::vfs::Result;

impl Kernel<'_> {
    pub(super) fn requeue(&mut self, op: u32, a: [usize; 6]) -> Result<usize> {
        let [from, flags, wake, move_limit, to, expected] = a;
        let (wake, move_limit) = (wake as i32, move_limit as i32);
        if wake < 0 || move_limit < 0 || to & 3 != 0 {
            return Err(22);
        }
        if from >= memory::USER_LIMIT || to >= memory::USER_LIMIT {
            return Err(14);
        }
        let private = flags as u32 & PRIVATE != 0;
        let mut word = [0u8; 4];
        if !private {
            // Resolve both mappings before any result is published.
            self.copyin(to, &mut word)?;
        }
        if !private || op == CMP_REQUEUE {
            self.copyin(from, &mut word)?;
            if op == CMP_REQUEUE && u32::from_le_bytes(word) != expected as u32 {
                return Err(AGAIN);
            }
        }
        let mm = self.task().mm;
        let source = self.identity(mm, from, private);
        let destination = self.identity(mm, to, private);
        transfer(
            &mut self.tasks,
            &mut self.futex_seq,
            source,
            destination,
            wake as usize,
            move_limit as usize,
            Clock::sample(self.realtime_offset),
        )
    }
}

fn transfer(
    tasks: &mut [Task; TASKS],
    last: &mut u64,
    source: Identity,
    destination: Identity,
    wake: usize,
    move_limit: usize,
    now: Clock,
) -> Result<usize> {
    selection::expire_all(tasks, now);
    let waiting = tasks
        .iter()
        .filter(|t| selection::candidate(&t.pending.futex, source, u32::MAX).is_some())
        .count();
    let moved = waiting.saturating_sub(wake).min(move_limit);
    // Reserve enough sequence numbers to append the moved waiters in
    // order behind existing destination waiters. Failure must not wake
    // anyone. Moving to the same key counts each waiter only once.
    let append = if source == destination { 0 } else { moved };
    let end = last.checked_add(append as u64).ok_or(AGAIN)?;
    let woken = selection::wake_many(tasks, source, u32::MAX, wake);
    while *last < end {
        let (index, _) = selection::select(tasks, source, u32::MAX).expect("counted source waiter");
        let wait = tasks[index].pending.futex.as_mut().unwrap();
        *last += 1;
        wait.identity = destination;
        wait.sequence = *last;
    }
    Ok(woken + moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        futex::{TIMEOUT, Wait, enrollment::Deadline},
        resources::Key,
    };

    const FROM: Identity = Identity::Address(Key::NONE, 0x4000, true);
    const TO: Identity = Identity::Address(Key::NONE, 0x5000, true);
    const NOW: Clock = Clock {
        monotonic: 15,
        offset: 3,
    };

    fn put(tasks: &mut [Task; TASKS], index: usize, sequence: u64, identity: Identity, bits: u32) {
        tasks[index].pending.futex = Some(Wait {
            identity,
            bits,
            sequence,
            deadline: None,
            result: None,
            restartable: true,
        });
    }

    fn get(tasks: &[Task; TASKS], index: usize) -> Wait {
        tasks[index].pending.futex.unwrap()
    }

    #[test]
    fn transfers_append_in_source_order_after_existing_destination_waiters() {
        let mut tasks = [const { Task::empty() }; TASKS];
        let mut last = 6;
        put(&mut tasks, TASKS - 1, 1, FROM, 1);
        put(&mut tasks, 4, 2, FROM, 2);
        put(&mut tasks, 1, 3, FROM, 3);
        put(&mut tasks, 2, 4, FROM, 1);
        put(&mut tasks, 3, 5, TO, 2);
        put(&mut tasks, 5, 6, FROM, 2);
        tasks[5].pending.futex.as_mut().unwrap().result = Some(Ok(0));

        assert_eq!(transfer(&mut tasks, &mut last, FROM, TO, 1, 2, NOW), Ok(3));
        assert_eq!(last, 8);
        assert_eq!(get(&tasks, TASKS - 1).result, Some(Ok(0)));
        assert!(get(&tasks, 4).identity == TO && get(&tasks, 1).identity == TO);
        assert_eq!(get(&tasks, 4).sequence, 7);
        assert_eq!(get(&tasks, 1).sequence, 8);
        assert_eq!(get(&tasks, 5).sequence, 6);
        assert_eq!(selection::wake(&mut tasks, TO, 3, 1, NOW), 1);
        assert_eq!(get(&tasks, 3).result, Some(Ok(0)));
        assert_eq!(selection::wake(&mut tasks, TO, 1, 5, NOW), 1);
        assert_eq!(get(&tasks, 1).result, Some(Ok(0)));
        assert_eq!(get(&tasks, 4).result, None);
        assert_eq!(selection::wake(&mut tasks, FROM, u32::MAX, 8, NOW), 1);
        assert_eq!(get(&tasks, 2).result, Some(Ok(0)));
        assert_eq!(selection::wake(&mut tasks, TO, 2, 5, NOW), 1);
        assert_eq!(get(&tasks, 4).result, Some(Ok(0)));
    }

    #[test]
    fn zero_wakes_only_moves_live_waiters_and_retains_deadline_and_restart_policy() {
        let mut tasks = [const { Task::empty() }; TASKS];
        let mut last = 3;
        for index in 1..=3 {
            put(&mut tasks, index, index as u64, FROM, 4);
            let wait = tasks[index].pending.futex.as_mut().unwrap();
            wait.deadline = Some(Deadline {
                nanos: 17 + index as u64,
                realtime: true,
            });
            wait.restartable = false;
        }
        assert_eq!(transfer(&mut tasks, &mut last, FROM, TO, 0, 10, NOW), Ok(2));
        assert_eq!(get(&tasks, 1).result, Some(Err(TIMEOUT)));
        assert_eq!(get(&tasks, 2).result, None);
        assert!(!get(&tasks, 2).restartable);
        assert_eq!(last, 5);
        let later = Clock {
            monotonic: 15,
            offset: 4,
        };
        assert_eq!(selection::wake(&mut tasks, TO, 4, 10, later), 1);
        assert_eq!(get(&tasks, 2).result, Some(Err(TIMEOUT)));
        assert_eq!(get(&tasks, 3).result, Some(Ok(0)));
    }

    #[test]
    fn same_key_counts_once_and_exhaustion_cannot_publish_a_partial_wake() {
        let mut tasks = [const { Task::empty() }; TASKS];
        let mut last = u64::MAX - 1;
        for i in 0..3 {
            put(&mut tasks, i, i as u64 + 1, FROM, 1);
        }
        assert_eq!(
            transfer(&mut tasks, &mut last, FROM, TO, 1, 3, NOW),
            Err(AGAIN)
        );
        for i in 0..3 {
            let wait = get(&tasks, i);
            assert!(wait.identity == FROM && wait.result.is_none());
            assert_eq!(wait.sequence, i as u64 + 1);
        }
        assert_eq!(
            transfer(&mut tasks, &mut last, FROM, FROM, 1, 3, NOW),
            Ok(3)
        );
        assert_eq!(last, u64::MAX - 1);
        assert_eq!(transfer(&mut tasks, &mut last, FROM, TO, 1, 3, NOW), Ok(2));
        assert_eq!(last, u64::MAX);
        assert_eq!(transfer(&mut tasks, &mut last, FROM, TO, 0, 3, NOW), Ok(0));
        assert_eq!(get(&tasks, 2).sequence, last);
        assert!(get(&tasks, 2).identity == TO);
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn compare_and_argument_errors_leave_a_real_enrollment_untouched() {
        use crate::{
            RETRY,
            futex::{REQUEUE, WAIT, WAKE},
            test_support::{USER, kernel},
        };
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        k.tasks[1].mm = k.spaces.share(k.task().mm);
        k.copyout(USER, &31u32.to_le_bytes()).unwrap();
        let wait = [USER, (WAIT | PRIVATE) as usize, 31, 0, 0, 0];
        assert_eq!(k.futex(wait), Err(RETRY));
        k.current = 1;
        let cmd = |wake, limit, to, value| {
            [
                USER,
                (CMP_REQUEUE | PRIVATE) as usize,
                wake,
                limit,
                to,
                value,
            ]
        };
        let dest = USER + 4;
        assert_eq!(k.futex(cmd(1, 1, dest, 30)), Err(AGAIN));
        assert_eq!(k.futex(cmd(usize::MAX, 1, dest, 31)), Err(22));
        assert_eq!(k.futex(cmd(1, usize::MAX, dest, 31)), Err(22));
        assert_eq!(k.futex(cmd(1, 1, dest + 1, 31)), Err(22));
        assert_eq!(k.futex(cmd(1, 1, memory::USER_LIMIT, 31)), Err(14));
        assert_eq!(k.futex(cmd(0, 0, dest, 31)), Ok(0));
        assert_eq!(k.futex(cmd(0, 1, dest, 31)), Ok(1));
        let wake = |address| [address, (WAKE | PRIVATE) as usize, 1, 0, 0, 0];
        assert_eq!(k.futex(wake(USER)), Ok(0));
        assert_eq!(
            k.futex([dest, (REQUEUE | PRIVATE) as usize, 0, 1, USER, 99]),
            Ok(1)
        );
        assert_eq!(k.futex(wake(dest)), Ok(0));
        assert_eq!(k.futex(wake(USER)), Ok(1));
        k.current = 0;
        assert_eq!(k.futex(wait), Ok(0));
    }
}
