//! One scheduling weight per thread. Every dispatch is one opportunity:
//! CPU-bound work gets a timer quantum and a syscall may yield early.
use crate::{Kernel, State, TASKS, Task, system::caps};

const EINVAL: i32 = 22;
const ESRCH: i32 = 3;

#[derive(Default, Clone, Copy)]
pub(crate) struct Priority {
    nice: i8,
    credit: i32,
}

impl Priority {
    pub const NORMAL: Self = Self { nice: 0, credit: 0 };
    pub fn inherited(self) -> Self {
        Self {
            nice: self.nice,
            credit: 0,
        }
    }
    pub fn nice(self) -> i8 {
        self.nice
    }
    fn weight(self) -> i32 {
        20 - i32::from(self.nice)
    }
}

#[derive(Clone, Copy)]
enum Which {
    Process(i32),
    Group(i32),
    User(u32),
}
impl Which {
    fn parse(kind: i32, id: i32, caller: &Task, pgid: i32) -> Result<Self, i32> {
        match kind {
            0 => Ok(Self::Process(if id == 0 { caller.tid } else { id })),
            1 => Ok(Self::Group(if id == 0 { pgid } else { id })),
            2 => Ok(Self::User(id as u32)),
            _ => Err(EINVAL),
        }
    }
    fn matches(self, t: &Task, processes: &crate::Processes) -> bool {
        if t.state == State::Free {
            return false;
        }
        match self {
            Self::Process(pid) => t.tid == pid,
            Self::Group(group) => processes[t.group].pgid == group,
            Self::User(uid) => uid == 0,
        }
    }
}

impl Kernel<'_> {
    pub(crate) fn priority_call(&mut self, set: bool, a: [usize; 6]) -> Result<usize, i32> {
        let who = Which::parse(a[0] as i32, a[1] as i32, self.task(), self.process().pgid)?;
        let requested = set.then_some((a[2] as i32).clamp(-20, 19) as i8);
        let privileged = self.task().caps.has(caps::SYS_NICE);
        priority(&mut self.tasks, &self.processes, who, requested, privileged)
    }
}

fn priority(
    tasks: &mut [Task],
    processes: &crate::Processes,
    who: Which,
    requested: Option<i8>,
    privileged: bool,
) -> Result<usize, i32> {
    let mut best = None;
    for t in tasks.iter().filter(|t| who.matches(t, processes)) {
        if let Some(nice) = requested
            && nice < t.priority.nice
            && !privileged
        {
            return Err(13); // EACCES
        }
        best = Some(best.unwrap_or(0).max(t.priority.weight()));
    }
    let best = best.ok_or(ESRCH)?;
    let Some(nice) = requested else {
        // Raw Linux getpriority avoids returning a value in the errno range.
        return Ok(best as usize);
    };
    for t in tasks.iter_mut().filter(|t| who.matches(t, processes)) {
        t.priority.nice = nice;
    }
    Ok(0)
}

/// Smooth weighted round robin. Only eligible tasks earn a share and the
/// winner pays the total weight. The existing cursor breaks ties. Sleeping
/// tasks cannot bank future service. All normal tasks retain the old scan.
pub(crate) fn candidates(
    tasks: &mut [Task; TASKS],
    blocked: &[bool; TASKS],
    free: usize,
) -> ([bool; TASKS], i32) {
    if !tasks
        .iter()
        .any(|t| t.state == State::Live && t.priority.nice != 0)
    {
        return (*blocked, 0);
    }
    let ready = core::array::from_fn(|i| {
        let t = &tasks[i];
        t.state == State::Live
            && t.context.is_some()
            && !blocked[i]
            && (t.pending.is_some() || t.affinity & free != 0)
    });
    credits(tasks, &ready)
}

fn credits(tasks: &mut [Task; TASKS], ready: &[bool; TASKS]) -> ([bool; TASKS], i32) {
    let mut total = 0;
    let mut high = i32::MIN;
    for (task, &active) in tasks.iter_mut().zip(ready) {
        if active {
            let p = &mut task.priority;
            total += p.weight();
            p.credit = p.credit.saturating_add(p.weight());
            high = high.max(p.credit);
        }
    }
    (
        core::array::from_fn(|i| !ready[i] || tasks[i].priority.credit != high),
        total,
    )
}

pub(crate) fn charge(t: &mut Task, cost: i32) {
    t.priority.credit = t.priority.credit.saturating_sub(cost);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priorities_are_inherited_and_group_queries_return_the_best() {
        let mut tasks = [const { Task::empty() }; 3];
        let mut processes = crate::Processes::new();
        for (i, t) in tasks.iter_mut().enumerate() {
            t.state = State::Live;
            t.tid = i as i32 + 1;
            t.group = processes.insert(i, crate::Process::new(t.tid, 0));
            processes[t.group].pgid = if i == 2 { 2 } else { 1 };
        }
        let group = Which::parse(1, 0, &tasks[0], 1).unwrap();
        assert_eq!(
            priority(&mut tasks, &processes, group, Some(7), false),
            Ok(0)
        );
        assert_eq!(priority(&mut tasks, &processes, group, None, false), Ok(13));
        assert_eq!(
            priority(&mut tasks, &processes, Which::User(0), None, false),
            Ok(20)
        );
        assert_eq!(
            priority(&mut tasks, &processes, Which::User(9), None, false),
            Err(ESRCH)
        );
        assert_eq!(
            priority(&mut tasks, &processes, Which::Process(2), Some(-1), false),
            Err(13)
        );
        assert_eq!(
            priority(&mut tasks, &processes, Which::Process(2), Some(-1), true),
            Ok(0)
        );
        assert_eq!(priority(&mut tasks, &processes, group, None, false), Ok(21));
        assert_eq!(tasks[1].priority.inherited().nice(), -1);
    }

    #[test]
    fn every_runnable_weight_gets_a_share_and_sleep_earns_no_credit() {
        let mut tasks = [const { Task::empty() }; TASKS];
        let mut ready = [false; TASKS];
        for (i, nice) in [-20, 0, 19, -20].into_iter().enumerate() {
            tasks[i].priority.nice = nice;
            ready[i] = i != 3;
        }
        let mut runs = [0; TASKS];
        for _ in 0..610 {
            let (blocked, cost) = credits(&mut tasks, &ready);
            let i = blocked.iter().position(|&b| !b).unwrap();
            charge(&mut tasks[i], cost);
            runs[i] += 1;
        }
        assert_eq!(&runs[..4], &[400, 200, 10, 0]);
        assert_eq!(tasks[3].priority.credit, 0);
        assert_eq!(credits(&mut tasks, &[false; TASKS]), ([true; TASKS], 0));
    }
}
