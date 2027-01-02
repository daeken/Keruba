//! A process remains addressable at its original leader slot until wait
//! consumes its status. A non-recycled TGID disambiguates later slot reuse.
use super::members::Members;
use crate::{Kernel, TASKS, Task, procfs};
use core::ops::{Index, IndexMut};
use keruba_linux::vfs::{DirectoryEntry, Node, ROOT};

const _: () = assert!(TASKS <= u64::BITS as usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GroupId {
    pub slot: usize,
    pub pid: i32,
}

impl GroupId {
    pub const NONE: Self = Self {
        slot: TASKS,
        pid: 0,
    };
}

pub(crate) struct Process {
    pub pid: i32,
    pub ppid: i32,
    // The parent process is visible to getppid. The creating (or adopting)
    // thread owns __WNOTHREAD waits and parent-death notification.
    pub parent_tid: i32,
    pub members: Members,
    pub departed: procfs::Usage,
    pub children: procfs::Usage,
    pub pgid: i32,
    pub sid: i32,
    // Threads share the process's controlling terminal. One process can
    // detach without leaving its session or changing another process.
    pub has_ctty: bool,
    pub cwd: Node,
    #[cfg(feature = "large-root")]
    pub cgroup: Option<Node>,
    pub exe: Option<DirectoryEntry>,
    pub execed: bool,
    pub oom_score_adj: procfs::OomScoreAdj,
    pub umask: u32,
    pub stack_limit: crate::system::StackLimit,
    // Threads can have separate tables after clone, unshare or close_range.
    // The limit belongs to the process until its status is reaped.
    pub nofile: keruba_linux::fd::FileLimit,
    pub dispositions: keruba_linux::signal::Dispositions,
    pub stop_event: Option<u32>,
    pub killed: bool,
    pub cpu_timers: crate::system::CpuTimers,
    pub alarm: Option<u64>,
    pub alarm_interval: u64,
}

impl Process {
    pub fn controls(&self, session: i32) -> bool {
        self.has_ctty && session > 0 && self.sid == session
    }

    pub const fn new(pid: i32, ppid: i32) -> Self {
        Self {
            pid,
            ppid,
            parent_tid: ppid,
            members: Members::vacant(),
            departed: procfs::Usage::EMPTY,
            children: procfs::Usage::EMPTY,
            pgid: pid,
            sid: pid,
            has_ctty: false,
            cwd: ROOT,
            #[cfg(feature = "large-root")]
            cgroup: None,
            exe: None,
            execed: false,
            oom_score_adj: procfs::OomScoreAdj::ZERO,
            umask: 0o022,
            stack_limit: crate::system::StackLimit::INITIAL,
            nofile: keruba_linux::fd::FileLimit::INITIAL,
            dispositions: keruba_linux::signal::Dispositions::new(),
            stop_event: None,
            killed: false,
            cpu_timers: crate::system::CpuTimers::EMPTY,
            alarm: None,
            alarm_interval: 0,
        }
    }
}

pub(crate) struct Processes([Process; TASKS]);

impl Processes {
    pub const fn new() -> Self {
        Self([const { Process::new(0, 0) }; TASKS])
    }

    pub fn insert(&mut self, slot: usize, mut process: Process) -> GroupId {
        let pid = process.pid;
        assert!(pid > 0 && self.0[slot].pid == 0);
        assert!(process.members.is_empty());
        process.members = process.members.join(slot).expect("process leader");
        self.0[slot] = process;
        GroupId { slot, pid }
    }

    pub fn contains(&self, id: GroupId) -> bool {
        id.pid > 0 && self.0.get(id.slot).is_some_and(|p| p.pid == id.pid)
    }

    pub fn assert_owners(&self, tasks: &[Task; TASKS]) {
        for task in tasks {
            if task.state != crate::State::Free {
                assert!(self.contains(task.group));
            }
        }
        for (slot, process) in self.0.iter().enumerate() {
            if process.pid == 0 {
                continue;
            }
            let group = GroupId {
                slot,
                pid: process.pid,
            };
            let leader = &tasks[slot];
            assert!(leader.state != crate::State::Free && leader.leader() && leader.group == group);
            let active: [bool; TASKS] =
                core::array::from_fn(|i| tasks[i].active() && tasks[i].group == group);
            assert!(process.members.matches(&active), "wrong live thread slots");
            assert_eq!(
                process.members.is_empty(),
                matches!(leader.state, crate::State::Zombie(_))
            );
        }
    }

    // Only the leader acquires a newly assigned terminal. A child
    // inherits the association by fork, never just by matching a SID.
    pub fn set_session_tty(&mut self, sid: i32, attached: bool) {
        for process in self.iter_mut().filter(|p| p.sid == sid) {
            process.has_ctty = attached && process.pid == sid;
        }
    }

    pub fn remove(&mut self, id: GroupId) {
        assert!(self[id].members.is_empty());
        assert!(self[id].exe.is_none());
        self[id] = Process::new(0, 0);
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn occupied(&self) -> usize {
        self.0.iter().filter(|p| p.pid != 0).count()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Process> {
        self.0.iter_mut().filter(|p| p.pid != 0)
    }
}

impl Index<GroupId> for Processes {
    type Output = Process;
    fn index(&self, id: GroupId) -> &Process {
        let p = &self.0[id.slot];
        assert_eq!(p.pid, id.pid, "stale process reference");
        p
    }
}
impl IndexMut<GroupId> for Processes {
    fn index_mut(&mut self, id: GroupId) -> &mut Process {
        let p = &mut self.0[id.slot];
        assert_eq!(p.pid, id.pid, "stale process reference");
        p
    }
}

impl Task {
    pub fn active(&self) -> bool {
        matches!(
            self.state,
            crate::State::Live | crate::State::Vfork | crate::State::Stopped
        )
    }

    pub fn leader(&self) -> bool {
        self.tid == self.group.pid && self.tid > 0
    }
}

impl Kernel<'_> {
    pub(crate) fn process(&self) -> &Process {
        &self.processes[self.task().group]
    }
    pub(crate) fn process_mut(&mut self) -> &mut Process {
        &mut self.processes[self.tasks[self.current].group]
    }
}
