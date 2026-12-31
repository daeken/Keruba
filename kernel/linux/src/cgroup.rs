//! Unified hierarchy with one thread per process and no resource controllers.
//! Membership is a live property of the task table, never file payload. None
//! means the root, including processes started before the first mount.
use crate::{Kernel, State, TASKS, Task, procfs::slice_at};
use keruba_linux::{
    signal::SignalInfo,
    vfs::{Node, Result, cgroup::Field},
};

fn participating(task: &Task) -> bool {
    task.leader() && matches!(task.state, State::Live | State::Vfork | State::Stopped)
}

fn member_id(data: &[u8], caller: i32) -> Result<i32> {
    let digits = data.trim_ascii();
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return Err(22);
    }
    let pid = digits
        .iter()
        .try_fold(0i32, |n, b| {
            n.checked_mul(10)?.checked_add(i32::from(*b - b'0'))
        })
        .ok_or(22)?;
    Ok(if pid == 0 { caller } else { pid })
}

fn members(
    tasks: &[Task],
    processes: &crate::Processes,
    group: Option<Node>,
    offset: u64,
    out: &mut [u8],
) -> usize {
    let mut bytes = [0; 11 * TASKS];
    let mut len = 0;
    for task in tasks
        .iter()
        .filter(|t| participating(t) && processes[t.group].cgroup == group)
    {
        let mut pid = task.tid;
        let start = len;
        loop {
            bytes[len] = b'0' + (pid % 10) as u8;
            len += 1;
            pid /= 10;
            if pid == 0 {
                break;
            }
        }
        bytes[start..len].reverse();
        bytes[len] = b'\n';
        len += 1;
    }
    slice_at(&bytes[..len], offset, out)
}

impl Kernel<'_> {
    fn participates_below(&self, task: &Task, group: Node) -> bool {
        participating(task)
            && match self.processes[task.group].cgroup {
                None => self.fs.cgroup_root() == Some(group),
                Some(child) => self.fs.directory_within(child, group),
            }
    }

    pub(crate) fn cgroup_populated(&self, group: Node) -> bool {
        self.tasks
            .iter()
            .any(|task| self.participates_below(task, group))
    }

    // There is a populated edge only where the changed task is the sole
    // difference. Stop at the first shared or otherwise populated ancestor.
    fn notify_cgroup_edge(
        &mut self,
        mut group: Option<Node>,
        other: Option<Node>,
        except: Option<usize>,
    ) {
        while let Some(node) = group {
            if other.is_some_and(|other| self.fs.directory_within(other, node))
                || self
                    .tasks
                    .iter()
                    .enumerate()
                    .any(|(i, task)| Some(i) != except && self.participates_below(task, node))
            {
                break;
            }
            self.fs.notify_cgroup_events(node);
            group = self.fs.cgroup_parent(node);
        }
    }

    pub(crate) fn cgroup_task_exited(&mut self, task: usize) {
        self.notify_cgroup_edge(self.processes[self.tasks[task].group].cgroup, None, None);
    }

    pub(crate) fn read_proc_cgroup(
        &self,
        slot: usize,
        offset: u64,
        out: &mut [u8],
    ) -> Result<usize> {
        let Some(group) = self.processes[self.tasks[slot].group].cgroup else {
            return Ok(slice_at(b"0::/\n", offset, out));
        };
        let root = self.fs.cgroup_root().ok_or(19)?;
        let mut base = [0; 4096];
        let mut path = [0; 4096 + 3];
        let prefix = self.fs.getcwd(root, &mut base)? - 1;
        let end = self.fs.getcwd(group, &mut path[..4096])? - 1;
        if !path[..end].starts_with(&base[..prefix]) || path.get(prefix) != Some(&b'/') {
            return Err(19);
        }
        path.copy_within(prefix..end, 3);
        path[..3].copy_from_slice(b"0::");
        let n = 3 + end - prefix;
        path[n] = b'\n';
        Ok(slice_at(&path[..=n], offset, out))
    }

    pub(crate) fn read_cgroup(&self, node: Node, offset: u64, out: &mut [u8]) -> Result<usize> {
        let (group, field) = self.fs.cgroup_file(node).ok_or(19)?;
        if !self.fs.cgroup_group(group) {
            return Err(19);
        }
        let value: &[u8] = match field {
            Field::Procs | Field::Threads => {
                let id = (Some(group) != self.fs.cgroup_root()).then_some(group);
                return Ok(members(&self.tasks, &self.processes, id, offset, out));
            }
            Field::Controllers | Field::SubtreeControl => b"",
            Field::Type => b"domain\n",
            Field::Events if self.cgroup_populated(group) => b"populated 1\nfrozen 0\n",
            Field::Events => b"populated 0\nfrozen 0\n",
            Field::Kill => return Err(9),
        };
        Ok(slice_at(value, offset, out))
    }

    pub(crate) fn write_cgroup(&mut self, group: Node, field: Field, data: &[u8]) -> Result<()> {
        if !self.fs.cgroup_group(group) {
            return Err(19);
        }
        let caller = self.process().pid;
        match field {
            Field::Procs | Field::Threads => {
                let pid = member_id(data, caller)?;
                let root = self.fs.cgroup_root();
                let index = self
                    .tasks
                    .iter()
                    .position(|t| t.tid == pid && participating(t))
                    .ok_or(3)?;
                // No threaded subtrees. cgroup.threads may only move within
                // the same resource domain.
                let destination = (root != Some(group)).then_some(group);
                let source = self.processes[self.tasks[index].group].cgroup;
                if field == Field::Threads && source != destination {
                    return Err(95);
                }
                if source != destination {
                    self.processes[self.tasks[index].group].cgroup = destination;
                    self.notify_cgroup_edge(source, destination, None);
                    self.notify_cgroup_edge(destination, source, Some(index));
                }
                Ok(())
            }
            Field::Kill => {
                let n = core::str::from_utf8(data.trim_ascii())
                    .map_err(|_| 22)?
                    .parse::<u64>()
                    .map_err(|_| 22)?;
                if n != 1 {
                    return Err(34);
                }
                for i in 0..TASKS {
                    if self.participates_below(&self.tasks[i], group) {
                        self.send(self.tasks[i].group.pid, SignalInfo::user(9, 0, caller, 0))?;
                    }
                }
                Ok(())
            }
            Field::SubtreeControl if data.trim_ascii().is_empty() => Ok(()),
            Field::SubtreeControl => Err(2),
            Field::Type => Err(95),
            Field::Controllers | Field::Events => Err(9),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_lists_exclude_exited_tasks_and_support_partial_reads() {
        let mut tasks = [const { Task::empty() }; 4];
        let mut processes = crate::Processes::new();
        for (i, t) in tasks.iter_mut().enumerate() {
            t.tid = i as i32 + 11;
            t.group = processes.insert(i, crate::Process::new(t.tid, 0));
            t.state = State::Live;
        }
        tasks[0].state = State::Zombie(0);
        processes[tasks[2].group].cgroup = Some(keruba_linux::vfs::ROOT);
        tasks[3].state = State::Stopped;
        let mut out = [0; 6];
        assert_eq!(members(&tasks, &processes, None, 0, &mut out), 6);
        assert_eq!(&out, b"12\n14\n");
        assert_eq!(members(&tasks, &processes, None, 2, &mut out[..3]), 3);
        assert_eq!(&out[..3], b"\n14");
        assert_eq!(members(&tasks, &processes, None, 6, &mut out), 0);
    }

    #[test]
    fn a_zero_member_request_moves_the_writer() {
        assert_eq!(member_id(b"0\n", 21), Ok(21));
        assert_eq!(member_id(b" 14\n", 21), Ok(14));
        for bad in [b"".as_slice(), b"-1", b"1 2", b"10\0", b"2147483648"] {
            assert_eq!(member_id(bad, 21), Err(22));
        }
    }
}
