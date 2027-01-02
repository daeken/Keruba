//! Process-shared and private Linux PI futexes for Keruba's SCHED_OTHER
//! threads. The slow path runs under the same exclusive roots as WAIT/WAKE.
//! The successful user-word store is the handoff point. No waiting thread
//! needs to retry an atomic acquisition after that store.
//! https://docs.kernel.org/locking/pi-futex.html
//! https://github.com/torvalds/linux/blob/v6.12/kernel/futex/pi.c
use super::{Clock, Identity, Kernel, RETRY, Result, TIMEOUT, arguments::Inputs};
use crate::{TASKS, Task};

#[cfg(test)]
mod tests;

const LOCK: u32 = 6;
const UNLOCK: u32 = 7;
const TRY: u32 = 8;
const LOCK2: u32 = 13;
const PRIVATE: u32 = 128;
const REALTIME: u32 = 256;
const WAITERS: u32 = 1 << 31;
const DIED: u32 = 1 << 30;
const TID: u32 = DIED - 1;

#[derive(Clone, Copy)]
pub(crate) struct Wait {
    key: Identity,
    owner: i32,
    sequence: u64,
    deadline: Option<(u64, bool)>,
    result: Option<Result<usize>>,
}

impl Wait {
    fn expire(&mut self, now: Clock) {
        if self.result.is_none()
            && let Some((end, real)) = self.deadline
        {
            let time = if real {
                now.monotonic.saturating_add(now.offset)
            } else {
                now.monotonic
            };
            if time >= end {
                self.result = Some(Err(TIMEOUT));
            }
        }
    }
    fn waiting(self, key: Identity) -> bool {
        self.key == key && self.result.is_none()
    }
}

fn sample(tasks: &mut [Task; TASKS], now: Clock) {
    for t in tasks {
        if let Some(w) = &mut t.pending.pi {
            w.expire(now);
        }
    }
}

// TIDs are never reused during a boot. Never donate to a recycled slot.
// A blocked thread has at most one outgoing edge. Bound the walk even
// for a chain where the last owner is itself contending on another lock.
fn owner(tasks: &[Task; TASKS], tid: i32) -> Option<usize> {
    tasks.iter().position(|t| t.tid == tid && t.active())
}

fn next_owner(task: &Task) -> Option<i32> {
    task.pending
        .pi
        .filter(|w| w.result.is_none())
        .map(|w| w.owner)
}

fn chain(tasks: &[Task; TASKS], mut tid: i32, caller: i32) -> Result<()> {
    for _ in 0..TASKS {
        if tid == caller {
            return Err(35);
        }
        let index = owner(tasks, tid).ok_or(3)?;
        let Some(next) = next_owner(&tasks[index]) else {
            return Ok(());
        };
        tid = next;
    }
    Err(35)
}

/// Compute the minimum nice value along each donation chain. These values
/// only affect CPU dispatch and never replace the base nice or I/O class.
pub(crate) fn inherited(tasks: &[Task; TASKS]) -> [i8; TASKS] {
    let mut values = core::array::from_fn(|i| tasks[i].priority.nice());
    let edges: [Option<usize>; TASKS] =
        core::array::from_fn(|i| next_owner(&tasks[i]).and_then(|pid| owner(tasks, pid)));
    for _ in 0..TASKS {
        let mut changed = false;
        for (i, edge) in edges.iter().enumerate() {
            if let Some(j) = *edge
                && values[i] < values[j]
            {
                values[j] = values[i];
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    values
}

// Linux treats non-RT contenders alike for the handoff. Queue by
// enrollment, independent of which task slots happen to be occupied.
fn first(tasks: &[Task; TASKS], key: Identity, owner: i32) -> Option<i32> {
    tasks
        .iter()
        .filter_map(|task| {
            task.pending
                .pi
                .filter(|w| w.waiting(key) && w.owner == owner)
                .map(|w| (w.sequence, task.tid))
        })
        .min()
        .map(|(_, tid)| tid)
}

fn commit(tasks: &mut [Task; TASKS], key: Identity, old: i32, new: i32) {
    for task in tasks {
        if let Some(w) = &mut task.pending.pi
            && w.waiting(key)
            && w.owner == old
        {
            if task.tid == new {
                w.result = Some(Ok(0));
            } else {
                w.owner = new;
            }
        }
    }
}

pub(super) fn handles(flags: u32) -> bool {
    matches!(flags & !(PRIVATE | REALTIME), LOCK | TRY | UNLOCK | LOCK2)
}

pub(super) fn completed(k: &mut Kernel<'_>) -> bool {
    if k.task().pending.pi.is_none() {
        return false;
    }
    let now = k.futex_clock();
    let w = k.task_mut().pending.pi.as_mut().unwrap();
    w.expire(now);
    w.result.is_some()
}

pub(super) fn enter(k: &mut Kernel<'_>, a: [usize; 6]) -> Result<usize> {
    if k.task().pending.pi.is_some() {
        if !completed(k) {
            return Err(RETRY);
        }
        return k.task_mut().pending.pi.take().unwrap().result.unwrap();
    }
    let address = a[0];
    let flags = a[1] as u32;
    let op = flags & !(PRIVATE | REALTIME);
    if flags & REALTIME != 0 && op != LOCK2 {
        return Err(38);
    }
    let deadline = if matches!(op, LOCK | LOCK2) && a[3] != 0 {
        Some((k.read_timespec(a[3])?, op == LOCK || flags & REALTIME != 0))
    } else {
        None
    };
    if address & 3 != 0 {
        return Err(22);
    }
    let word = k.word(address)?;
    let tid = k.task().tid;
    let current = (word & TID) as i32;
    if op == UNLOCK && current != tid {
        return Err(1);
    }
    let private = flags & PRIVATE != 0;
    let key = k.identity(k.task().mm, address, private);
    let now = k.futex_clock();
    sample(&mut k.tasks, now);
    if k.tasks.iter().any(|task| {
        task.pending
            .futex
            .is_some_and(|w| w.identity == key && w.result.is_none())
            || task
                .pending
                .pi
                .is_some_and(|w| w.waiting(key) && w.owner != current)
    }) {
        return Err(22);
    }
    if op == UNLOCK {
        if let Some(next) = first(&k.tasks, key, tid) {
            k.store(address, next as u32 | WAITERS)?;
            commit(&mut k.tasks, key, tid, next);
        } else {
            k.store(address, 0)?;
        }
        return Ok(0);
    }
    if current == tid {
        return Err(35);
    }
    if current == 0 {
        k.store(address, word & DIED | tid as u32)?;
        return Ok(0);
    }
    if private && owner(&k.tasks, current).is_none_or(|i| k.tasks[i].mm != k.task().mm) {
        return Err(3);
    }
    chain(&k.tasks, current, tid)?;
    if op == TRY {
        return Err(11);
    }
    let sequence = k.futex_seq.checked_add(1).ok_or(11)?;
    let mut wait = Wait {
        key,
        owner: current,
        sequence,
        deadline,
        result: None,
    };
    wait.expire(now);
    if let Some(outcome) = wait.result {
        return outcome;
    }
    k.store(address, word | WAITERS)?;
    k.futex_seq = sequence;
    k.task_mut().pending.pi = Some(wait);
    Err(RETRY)
}

/// The robust-list adapter already checked the owner and published
/// OWNER_DIED. If a PI waiter is blocked, immediately give it ownership
/// while all user execution on this backing is still stopped.
pub(super) fn abandoned(k: &mut Kernel<'_>, slot: usize, address: usize, value: u32) -> Result<()> {
    if value & (DIED | WAITERS) != DIED | WAITERS {
        return Ok(());
    }
    let now = k.futex_clock();
    sample(&mut k.tasks, now);
    let mm = k.tasks[slot].mm;
    let tid = k.tasks[slot].tid;
    for private in [false, true] {
        let key = k.identity(mm, address, private);
        if let Some(next) = first(&k.tasks, key, tid) {
            k.memory.write(
                k.spaces[mm].space(),
                address,
                &(value | next as u32).to_le_bytes(),
            )?;
            commit(&mut k.tasks, key, tid, next);
            break;
        }
    }
    Ok(())
}

/// A missing or unreadable robust entry cannot leave a transfer pending
/// against a TID that can never unlock. An already committed result wins.
pub(super) fn retired(k: &mut Kernel<'_>, tid: i32) {
    let now = k.futex_clock();
    sample(&mut k.tasks, now);
    for task in &mut k.tasks {
        if let Some(w) = &mut task.pending.pi
            && w.owner == tid
            && w.result.is_none()
        {
            w.result = Some(Err(3));
        }
    }
}
