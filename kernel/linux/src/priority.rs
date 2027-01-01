//! One scheduling weight per thread. Every dispatch is one opportunity:
//! CPU-bound work gets a timer quantum and a syscall may yield early.
use crate::{Kernel, State, TASKS, Task, system::caps};

const EINVAL: i32 = 22;
const ESRCH: i32 = 3;

const CLASS_SHIFT: u32 = 13;
const BEST_EFFORT: u16 = 2 << CLASS_SHIFT;

// Linux 6.12 encodes three class bits, ten hint bits and three level
// bits. The level field cannot exceed seven. Preserve any supplied hint.
fn checked_io(value: u16, privileged: bool) -> Result<u16, i32> {
    match value >> CLASS_SHIFT {
        0 if value & 7 == 0 => Ok(value),
        1 if !privileged => Err(1), // EPERM for the real-time class
        1..=3 => Ok(value),
        _ => Err(EINVAL),
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Priority {
    nice: i8,
    // Linux exposes the raw setting separately from the effective value.
    // VirtIO block submits one synchronous request, so there is no device
    // queue to reorder. This field does not change CPU scheduling weights.
    io: u16,
    credit: i32,
}

impl Priority {
    pub const NORMAL: Self = Self {
        nice: 0,
        io: 0,
        credit: 0,
    };
    pub fn inherited(self) -> Self {
        Self {
            nice: self.nice,
            io: if self.io >> CLASS_SHIFT == 0 {
                0
            } else {
                self.io
            },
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
    pub(crate) fn io_priority_call(&mut self, set: bool, a: [usize; 6]) -> Result<usize, i32> {
        let requested = if set {
            let caps = self.task().caps;
            Some(checked_io(
                a[2] as u16,
                caps.has(caps::SYS_ADMIN) || caps.has(caps::SYS_NICE),
            )?)
        } else {
            None
        };
        // IOPRIO_WHO_* selectors start at one. PRIO_* starts at zero.
        let kind = (a[0] as i32).wrapping_sub(1);
        let who = Which::parse(kind, a[1] as i32, self.task(), self.process().pgid)?;
        io_priority(&mut self.tasks, &self.processes, who, requested)
    }

    pub(crate) fn priority_call(&mut self, set: bool, a: [usize; 6]) -> Result<usize, i32> {
        let who = Which::parse(a[0] as i32, a[1] as i32, self.task(), self.process().pgid)?;
        let requested = set.then_some((a[2] as i32).clamp(-20, 19) as i8);
        let privileged = self.task().caps.has(caps::SYS_NICE);
        priority(&mut self.tasks, &self.processes, who, requested, privileged)
    }
}

fn io_priority(
    tasks: &mut [Task],
    processes: &crate::Processes,
    who: Which,
    requested: Option<u16>,
) -> Result<usize, i32> {
    let mut best = None;
    for task in tasks.iter_mut().filter(|t| who.matches(t, processes)) {
        if let Some(value) = requested {
            if task.active() {
                task.priority.io = value;
            }
            best = Some(0);
            continue;
        }
        // An exited task has dropped its I/O context. Per-TID reads
        // return zero for an unset context. Group reads instead compare
        // effective priorities, deriving the default from CPU niceness.
        let raw = if task.active() { task.priority.io } else { 0 };
        let value = if matches!(who, Which::Process(_)) || raw >> CLASS_SHIFT != 0 {
            raw
        } else {
            BEST_EFFORT | ((task.priority.nice + 20) as u16 / 5)
        };
        best = Some(best.unwrap_or(u16::MAX).min(value));
    }
    best.map(usize::from).ok_or(ESRCH)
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
    weighted_turn(tasks, blocked, free).commit(tasks)
}

// A second weighted turn is only a proposal until both placements and
// the shared-root reservation preflight succeed. Refusing it must not
// give any task a share, even when a credit has reached saturation.
pub(crate) struct WeightedTurn {
    pub(crate) blocked: [bool; TASKS],
    credit: [i32; TASKS],
    cost: i32,
}

impl WeightedTurn {
    pub(crate) fn commit(self, tasks: &mut [Task; TASKS]) -> ([bool; TASKS], i32) {
        for (task, credit) in tasks.iter_mut().zip(self.credit) {
            task.priority.credit = credit;
        }
        (self.blocked, self.cost)
    }
}

pub(crate) fn weighted_turn(
    tasks: &[Task; TASKS],
    blocked: &[bool; TASKS],
    free: usize,
) -> WeightedTurn {
    let ready = core::array::from_fn(|i| {
        let t = &tasks[i];
        t.state == State::Live
            && t.context.is_some()
            && !blocked[i]
            && (t.pending.is_some() || t.affinity & free != 0)
    });
    credits(tasks, &ready)
}

fn credits(tasks: &[Task; TASKS], ready: &[bool; TASKS]) -> WeightedTurn {
    let mut cost = 0;
    let mut high = i32::MIN;
    let credit = core::array::from_fn(|i| {
        let p = tasks[i].priority;
        if !ready[i] {
            return p.credit;
        }
        let next = p.credit.saturating_add(p.weight());
        cost += p.weight();
        high = high.max(next);
        next
    });
    WeightedTurn {
        blocked: core::array::from_fn(|i| !ready[i] || credit[i] != high),
        credit,
        cost,
    }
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
    fn io_classes_validate_levels_and_do_not_change_cpu_weight() {
        assert_eq!(checked_io(0, false), Ok(0));
        assert_eq!(checked_io(7, false), Err(EINVAL));
        assert_eq!(checked_io(0x2001, false), Err(1));
        assert_eq!(checked_io(0x2001, true), Ok(0x2001));
        assert_eq!(checked_io(0x4027, false), Ok(0x4027)); // best effort with hint
        assert_eq!(checked_io(0x6000, false), Ok(0x6000));
        assert_eq!(checked_io(0x8000, true), Err(EINVAL));
        let p = Priority {
            io: 0x4005,
            nice: 3,
            credit: 91,
        };
        let inherited = p.inherited();
        assert_eq!(inherited.io, 0x4005);
        assert_eq!(inherited.weight(), 17);
        assert_eq!(inherited.credit, 0);
        // With no class, hints are not inherited by a new I/O context.
        assert_eq!(Priority { io: 8, ..p }.inherited().io, 0);
    }

    #[test]
    fn raw_io_queries_are_per_thread_but_group_and_user_queries_include_nice_defaults() {
        let mut tasks = [const { Task::empty() }; 3];
        let mut procs = crate::Processes::new();
        let pair = procs.insert(0, crate::Process::new(1, 0));
        let single = procs.insert(2, crate::Process::new(3, 0));
        procs[pair].pgid = 1;
        procs[single].pgid = 3;
        for (i, task) in tasks.iter_mut().enumerate() {
            task.state = State::Live;
            task.group = if i < 2 { pair } else { single };
            task.tid = i as i32 + 1;
            task.priority.nice = if i < 2 { 19 } else { -20 };
        }
        let mut query = |who, value| io_priority(&mut tasks, &procs, who, value);
        assert_eq!(query(Which::Process(2), None), Ok(0));
        assert_eq!(query(Which::Group(1), None), Ok(0x4007));
        assert_eq!(query(Which::User(0), None), Ok(0x4000));
        assert_eq!(query(Which::Group(1), Some(0x6000)), Ok(0));
        assert_eq!(query(Which::Process(1), None), Ok(0x6000));
        assert_eq!(query(Which::Process(2), None), Ok(0x6000));
        assert_eq!(query(Which::Process(3), None), Ok(0));
        assert_eq!(query(Which::Process(2), Some(0x4003)), Ok(0));
        assert_eq!(query(Which::Group(1), None), Ok(0x4003));
        assert_eq!(query(Which::User(99), Some(0)), Err(ESRCH));
        assert_eq!(query(Which::User(0), Some(0x4005)), Ok(0));
        assert_eq!(query(Which::Process(3), None), Ok(0x4005));
        tasks[2].state = State::Zombie(0);
        assert_eq!(
            io_priority(&mut tasks, &procs, Which::Process(3), None),
            Ok(0)
        );
        tasks[2].state = State::Free;
        assert_eq!(
            io_priority(&mut tasks, &procs, Which::Process(3), None),
            Err(ESRCH)
        );
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn io_priority_syscalls_translate_each_abi_and_reject_missing_targets() {
        use crate::test_support::{kernel, syscall};
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let get = (31, 252);
        let set = (30, 251);
        assert_eq!(syscall(&mut k, get, [1, 0, 0, 0, 0, 0]), Ok(0));
        assert_eq!(syscall(&mut k, set, [1, 0, 0x6000, 0, 0, 0]), Ok(0));
        assert_eq!(syscall(&mut k, get, [1, 1, 0, 0, 0, 0]), Ok(0x6000));
        assert_eq!(syscall(&mut k, get, [0, 0, 0, 0, 0, 0]), Err(EINVAL));
        assert_eq!(syscall(&mut k, get, [1, 2, 0, 0, 0, 0]), Err(ESRCH));
        assert_eq!(syscall(&mut k, set, [1, 2, 0x8000, 0, 0, 0]), Err(EINVAL));
        assert_eq!(syscall(&mut k, get, [1, 0, 0, 0, 0, 0]), Ok(0x6000));
    }

    #[test]
    fn preview_leaves_saturated_and_inactive_credits_unchanged_until_commit() {
        let mut tasks = [const { Task::empty() }; TASKS];
        tasks[0].priority.credit = i32::MAX - 1;
        tasks[1].priority.credit = i32::MAX;
        tasks[2].priority.credit = i32::MIN;
        tasks[3].priority.nice = 19;
        let ready = core::array::from_fn(|i| matches!(i, 0 | 2 | 3));
        let before = tasks.each_ref().map(|t| t.priority);
        let proposal = credits(&tasks, &ready);
        assert_eq!(tasks.each_ref().map(|t| t.priority), before);
        let (blocked, cost) = proposal.commit(&mut tasks);
        assert_eq!(cost, 41);
        assert_eq!(blocked, core::array::from_fn(|i| i != 0));
        assert_eq!(tasks[0].priority.credit, i32::MAX);
        assert_eq!(tasks[1].priority, before[1]);
        assert_eq!(tasks[2].priority.credit, i32::MIN + 20);
        assert_eq!(tasks[3].priority.credit, 1);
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
            let (blocked, cost) = credits(&tasks, &ready).commit(&mut tasks);
            let i = blocked.iter().position(|&b| !b).unwrap();
            charge(&mut tasks[i], cost);
            runs[i] += 1;
        }
        assert_eq!(&runs[..4], &[400, 200, 10, 0]);
        assert_eq!(tasks[3].priority.credit, 0);
        assert_eq!(
            credits(&tasks, &[false; TASKS]).commit(&mut tasks),
            ([true; TASKS], 0)
        );
    }
}
