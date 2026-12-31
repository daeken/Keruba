//! Linux CPU clock IDs describe a numeric task, a scope and a counter.
//! Resolve them under CPU 0 on every call. A saved clock ID holds no task
//! reference and cannot keep a joined thread or reaped process alive.
use super::{CLOCK_PROCESS_CPUTIME_ID, CLOCK_THREAD_CPUTIME_ID, EINVAL, NS_PER_SEC};
use crate::Kernel;

#[derive(Clone, Copy)]
enum Counter {
    Profile,
    User,
    Scheduler,
}

#[derive(Clone, Copy)]
pub(super) struct CpuClock {
    id: i32,
    thread: bool,
    counter: Counter,
}

pub(super) enum Query {
    Time,
    Resolution,
}

impl CpuClock {
    pub(super) fn decode(clock: i32) -> Result<Self, i32> {
        if matches!(clock, CLOCK_PROCESS_CPUTIME_ID | CLOCK_THREAD_CPUTIME_ID) {
            return Ok(Self {
                id: 0,
                thread: clock == CLOCK_THREAD_CPUTIME_ID,
                counter: Counter::Scheduler,
            });
        }
        if clock >= 0 {
            return Err(EINVAL);
        }
        // The low three bits encode PROF / VIRT / SCHED and PERTHREAD.
        // The rest is the complemented PID or TID. The fourth selector
        // does not name a CPU clock (including file-descriptor clocks).
        let counter = match clock & 3 {
            0 => Counter::Profile,
            1 => Counter::User,
            2 => Counter::Scheduler,
            _ => return Err(EINVAL),
        };
        Ok(Self {
            id: (!clock) >> 3,
            thread: clock & 4 != 0,
            counter,
        })
    }

    pub(super) fn target(self, k: &Kernel<'_>, query: Query) -> Result<usize, i32> {
        if self.id == 0 {
            return Ok(k.current);
        }
        let slot = k.find_tid(self.id).ok_or(EINVAL)?;
        let task = &k.tasks[slot];
        let allowed = if self.thread {
            task.group == k.task().group
        } else {
            // Linux pid_for_clock permits a process sample by the
            // calling thread's own TID, but getres requires a real PID.
            task.leader() || (matches!(query, Query::Time) && slot == k.current)
        };
        allowed.then_some(slot).ok_or(EINVAL)
    }

    pub(super) fn resolution(self) -> u64 {
        // Linux reports 1 ns for SCHED and one configured tick for
        // PROF/VIRT. Both reference kernels use CONFIG_HZ=250.
        match self.counter {
            Counter::Scheduler => 1,
            Counter::Profile | Counter::User => NS_PER_SEC / 250,
        }
    }

    pub(super) fn sample(self, k: &Kernel<'_>) -> Result<u64, i32> {
        let task = &k.tasks[self.target(k, Query::Time)?];
        let usage = if self.thread {
            task.usage
        } else {
            k.process_usage(task.group)
        };
        Ok(match self.counter {
            Counter::User => usage.user_time_ns(),
            Counter::Profile | Counter::Scheduler => usage.cpu_time_ns(),
        })
    }
}
