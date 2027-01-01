//! Linux thread-group operations. Every admitted thread clone shares the
//! process and VM and gets a private continuation. CLONE_FILES selects
//! the caller's descriptor table or a private copy of it.
use super::*;
use crate::{GroupId, procfs::Usage};

const FS: usize = 0x200;
const SIGHAND: usize = 0x800;
pub(super) const THREAD: usize = 0x10000;
const SYSVSEM: usize = 0x40000;
const DETACHED: usize = 0x400000;
const REQUIRED: usize = VM | FS | SIGHAND | THREAD;
const OPTIONAL: usize =
    CLONE_FILES | SYSVSEM | DETACHED | SETTLS | PARENT_SETTID | CHILD_SETTID | CHILD_CLEARTID;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ParentChange {
    ThreadExit,
    GroupExit,
    Exec,
}

impl Kernel<'_> {
    /// The first eight u64s are the original clone_args ABI. Only the
    /// thread shape is implemented here. Process launchers still get
    /// ENOSYS so they can use the supported legacy fork/vfork shapes.
    pub(super) fn clone3_thread(&mut self, address: usize, size: usize) -> Result<usize> {
        if size < 64 {
            return Err(22);
        }
        if size > 4096 {
            return Err(7);
        }
        let mut raw = [0; 88];
        let n = raw.len().min(size);
        self.copyin(address, &mut raw[..n])?;
        let field = |n: usize| usize::from_le_bytes(raw[n * 8..n * 8 + 8].try_into().unwrap());
        let flags = field(0);
        if flags & THREAD == 0 {
            return Err(38);
        }
        if size > raw.len() {
            let mut rest = [0; 64];
            let mut cursor = raw.len();
            while cursor < size {
                let chunk = (size - cursor).min(rest.len());
                self.copyin(address.checked_add(cursor).ok_or(14)?, &mut rest[..chunk])?;
                if rest[..chunk].iter().any(|b| *b != 0) {
                    return Err(7);
                }
                cursor += chunk;
            }
        }
        if field(4) != 0
            || field(5) == 0
            || field(6) == 0
            || field(8) != 0
            || field(9) != 0
            || field(10) != 0
        {
            return Err(22);
        }
        let sp = field(5).checked_add(field(6)).ok_or(22)?;
        self.clone_thread([flags, sp, field(3), field(7), field(2), 0])
    }

    pub(super) fn clone_thread(&mut self, args: [usize; 6]) -> Result<usize> {
        let [flags, sp, ptid, tls, ctid, _] = args;
        if flags & REQUIRED != REQUIRED
            || flags & !(REQUIRED | OPTIONAL) != 0
            || self.task().vfork_parent.is_some()
            || sp == 0
        {
            return Err(22);
        }
        #[cfg(keruba_x86)]
        if flags & SETTLS != 0 {
            crate::x86_abi::validate_tls_base(tls)?;
        }
        #[cfg(not(keruba_x86))]
        if sp & 15 != 0 {
            return Err(22);
        }
        self.check_write(sp - 1, 1)?;
        if flags & PARENT_SETTID != 0 {
            self.check_write(ptid, 4)?;
        }
        if flags & CHILD_SETTID != 0 {
            self.check_write(ctid, 4)?;
        }
        let slot = self
            .tasks
            .iter()
            .position(|t| t.state == State::Free)
            .ok_or(11)?;
        let (tid, next) = self.reserve_tid()?;
        let parent = &self.tasks[self.current];
        let group = parent.group;
        let space = self.spaces[parent.mm].space();
        let mut context = self.memory.thread(space, parent.ctx().regs)?;
        context.regs.sp = sp;
        context.regs.x[0] = 0;
        if flags & SETTLS != 0 {
            context.regs.tls = tls;
        }
        // Make copying the last fallible operation. On error neither the
        // caller's table nor the TID output words have changed.
        let fd_table = if flags & CLONE_FILES != 0 {
            self.tables.share(parent.fd_table)
        } else {
            self.tables
                .copy_for_thread(&mut self.files, parent.fd_table, group.pid)?
        };
        // All fallible admissions precede user stores and publication.
        if flags & PARENT_SETTID != 0 {
            self.memory.write(space, ptid, &tid.to_le_bytes()).unwrap();
        }
        if flags & CHILD_SETTID != 0 {
            self.memory.write(space, ctid, &tid.to_le_bytes()).unwrap();
        }
        let mut signals = parent.signals.fork();
        // CLONE_VM without CLONE_VFORK starts with the alternate stack disabled.
        signals.exec();
        self.tasks[slot] = Task {
            group,
            tid,
            state: State::Live,
            context: Some(context),
            mm: self.spaces.share(parent.mm),
            fd_table,
            affinity: parent.affinity,
            last_cpu: parent.last_cpu,
            priority: parent.priority.inherited(),
            command: parent.command,
            usage: Usage::new(),
            groups: parent.groups,
            caps: parent.caps,
            signals,
            clear_tid: if flags & CHILD_CLEARTID != 0 { ctid } else { 0 },
            ..Task::empty()
        };
        self.next_pid = next;
        let process = &mut self.processes[group];
        process.members = process.members.join(slot).expect("vacant thread slot");
        self.fs.publish_thread(slot, tid, group.slot);
        Ok(tid as usize)
    }

    pub(crate) fn process_usage(&self, group: GroupId) -> Usage {
        let mut total = self.processes[group].departed;
        for t in self.tasks.iter().filter(|t| t.group == group && t.active()) {
            total.add(t.usage);
        }
        total
    }

    pub(super) fn getrusage(&mut self, who: i32, out: usize) -> Result<usize> {
        let usage = match who {
            0 => self.process_usage(self.task().group),
            1 => self.task().usage,
            -1 => self.process().children,
            _ => return Err(22),
        };
        self.copyout(out, &usage.rusage())?;
        Ok(0)
    }

    /// A child is owned by one thread for __WNOTHREAD and PR_SET_PDEATHSIG.
    /// Keep ordinary waits process-wide. A worker that execs changes TID
    /// without dying, while all of its siblings actually exit.
    pub(super) fn reparent_children(&mut self, change: ParentChange) {
        use ParentChange::*;
        let tid = self.task().tid;
        let group = self.task().group;
        let pid = group.pid;
        let (adopter, new_tid) = if change == Exec {
            (group, pid)
        } else {
            let new_parent = if change == GroupExit { 1 } else { pid };
            let task = self
                .tasks
                .iter()
                .find(|t| t.active() && t.group.pid == new_parent && t.tid != tid)
                .expect("process or init has a live adopter");
            (task.group, task.tid)
        };
        // Snapshot requested notifications before changing the ownership
        // records. A dead leader may still have live siblings.
        let mut notices = [(0, 0); crate::TASKS];
        for (t, notice) in self.tasks.iter().zip(&mut notices) {
            if t.active() && t.parent_death_signal != 0 {
                let child = &self.processes[t.group];
                let dies = match change {
                    GroupExit => true,
                    ThreadExit => child.parent_tid == tid,
                    Exec => child.parent_tid != tid,
                };
                if child.ppid == pid && dies {
                    *notice = (child.pid, t.parent_death_signal);
                }
            }
        }
        for slot in 0..self.tasks.len() {
            let task = &self.tasks[slot];
            if task.state == State::Free || !task.leader() {
                continue;
            }
            let child = &mut self.processes[task.group];
            if child.ppid != pid || (change == ThreadExit && child.parent_tid != tid) {
                continue;
            }
            child.ppid = adopter.pid;
            child.parent_tid = new_tid;
            // A zombie gains a new recipient for SIGCHLD only when it
            // moves to another process. Its adopter may discard the status.
            if change == GroupExit
                && let State::Zombie(status) = task.state
                && self.notify_child_exit(adopter, task.tid, status)
            {
                self.reap_zombie(slot);
            }
        }
        for (child, signal) in notices {
            if signal != 0 {
                let _ = self.send(child, SignalInfo::user(signal, 0, pid, 0));
            }
        }
    }

    /// The last exiting thread publishes one wait status for the process.
    /// Keep a departed leader's slot reserved for its PID and proc records.
    pub(super) fn exit_thread(&mut self, status: u32) {
        let leader = self.task().group.slot;
        if self.process().members.sole(self.current) {
            let final_status = match self.tasks[leader].state {
                State::LeaderExited(s) => s,
                _ => status,
            };
            self.exit_current(final_status);
            return;
        }
        self.reparent_children(ParentChange::ThreadExit);
        let i = self.current;
        self.retire_thread(i);
        if i == leader {
            self.tasks[i].state = State::LeaderExited(status);
        } else {
            self.tasks[i] = Task::empty();
        }
    }

    pub(super) fn retire_thread(&mut self, i: usize) {
        assert!(self.tasks[i].active());
        self.tasks[i].pending.futex = None;
        self.release_robust_list(i);
        self.clear_child_tid(i);
        self.release_vfork(i);
        self.release_task(i);
        if !self.tasks[i].leader() {
            self.fs.unpublish_task(i);
        }
    }

    /// All siblings use the caller's root. Worker slices of shared roots
    /// return synchronously, so no sibling can have an outstanding ticket.
    pub(super) fn retire_siblings(&mut self) {
        let group = self.task().group;
        let active: [bool; crate::TASKS] =
            core::array::from_fn(|i| self.tasks[i].group == group && self.tasks[i].active());
        let members = self.processes[group].members;
        let survivor = self.current;
        let remaining = members
            .retire_others(self, &active, survivor)
            .expect("wrong live thread slots");
        assert_eq!(self.processes[group].members, remaining);
        assert!(remaining.sole(self.current));
    }

    /// Commit only after loading and pinning the new image. A worker that
    /// execs inherits the old leader's numeric TID and proc directory.
    pub(super) fn become_leader(&mut self) {
        self.reparent_children(ParentChange::Exec);
        self.retire_siblings();
        // The old list is keyed to the caller's original TID and VM.
        self.release_robust_list(self.current);
        // Siblings have left, but a vfork parent may still own this VM.
        self.clear_child_tid(self.current);
        let group = self.task().group;
        self.release_vfork(self.current);
        if self.current != group.slot {
            let process = &mut self.processes[group];
            process.members = process
                .members
                .become_leader(self.current, group.slot)
                .expect("exec survivor");
            self.fs.unpublish_task(self.current);
            let mut survivor = core::mem::replace(&mut self.tasks[self.current], Task::empty());
            survivor.tid = group.pid;
            self.tasks[group.slot] = survivor;
            self.current = group.slot;
            self.fs.set_caller(group.slot);
        }
    }
}

impl members::SiblingOps for Kernel<'_> {
    fn cancel_wait(&mut self, slot: usize) {
        self.tasks[slot].pending.futex = None;
    }

    fn retire_sibling(&mut self, slot: usize, remaining: Members) {
        let group = self.task().group;
        assert_ne!(slot, self.current);
        assert_eq!(self.tasks[slot].group, group);
        self.retire_thread(slot);
        assert_eq!(self.processes[group].members, remaining);
        if slot != group.slot {
            self.tasks[slot] = Task::empty();
        }
    }
}
