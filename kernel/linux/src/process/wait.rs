//! waitid and wait4 share a child selection and consumption path. SIGCHLD
//! delivery and collection of a child's status are independent operations.
use super::*;

const NOHANG: u32 = 1;
const STOPPED: u32 = 2;
const EXITED: u32 = 4;
const CONTINUED: u32 = 8;
const NOWAIT: u32 = 0x01000000;
const NOTHREAD: u32 = 0x20000000;
const ALL: u32 = 0x40000000;
const CLONE: u32 = 0x80000000;
const COMMON: u32 = NOHANG | STOPPED | CONTINUED | NOTHREAD | ALL | CLONE;
const ECHILD: i32 = 10;
const EINVAL: i32 = 22;

pub(super) fn exit_info(pid: i32, status: u32) -> SignalInfo {
    let (code, value) = if status & 127 == 0 {
        (1, (status >> 8) & 255)
    } else {
        (if status & 128 != 0 { 3 } else { 2 }, status & 127)
    };
    SignalInfo::child(code, pid, 0, value as i32)
}

#[derive(Debug, PartialEq, Eq)]
enum Which {
    All,
    Pid(i32),
    PidFd(i32),
    Group(i32),
}

struct Wait {
    which: Which,
    flags: u32,
    out: usize,
    usage: usize,
}

impl Wait {
    fn from_args(id: bool, a: [usize; 6], group: i32) -> Result<Self> {
        if id {
            let flags = a[3] as u32;
            if flags & !(COMMON | EXITED | NOWAIT) != 0
                || flags & (STOPPED | EXITED | CONTINUED) == 0
            {
                return Err(EINVAL);
            }
            let pid = a[1] as i32;
            let which = match a[0] as i32 {
                0 => Which::All,
                1 if pid > 0 => Which::Pid(pid),
                2 if pid >= 0 => Which::Group(if pid == 0 { group } else { pid }),
                3 if pid >= 0 => Which::PidFd(pid),
                _ => return Err(EINVAL),
            };
            Ok(Self {
                which,
                flags,
                out: a[2],
                usage: a[4],
            })
        } else {
            let flags = a[2] as u32;
            if flags & !COMMON != 0 {
                return Err(EINVAL);
            }
            let which = match a[0] as i32 {
                -1 => Which::All,
                0 => Which::Group(group),
                n if n < 0 => Which::Group(n.checked_neg().ok_or(3)?),
                n => Which::Pid(n),
            };
            Ok(Self {
                which,
                flags: flags | EXITED,
                out: a[1],
                usage: a[3],
            })
        }
    }

    fn eligible(&self, parent: i32, tid: i32, child: &Process) -> bool {
        // All supported clone forms specify SIGCHLD.
        child.ppid == parent
            && (self.flags & NOTHREAD == 0 || child.parent_tid == tid)
            && self.flags & (ALL | CLONE) != CLONE
            && match self.which {
                Which::All => true,
                Which::Pid(pid) => pid == child.pid,
                Which::PidFd(_) => unreachable!("resolve pidfd before matching children"),
                Which::Group(group) => group == child.pgid,
            }
    }

    fn report(&self, child: &Process, state: State) -> Option<(u32, SignalInfo)> {
        if let State::Zombie(status) = state
            && self.flags & EXITED != 0
        {
            return Some((status, exit_info(child.pid, status)));
        }
        let (status, code, value) = match child.stop_event {
            Some(0xffff) if self.flags & CONTINUED != 0 => (0xffff, 6, 18),
            Some(s) if s != 0xffff && self.flags & STOPPED != 0 => (s, 5, (s >> 8) & 255),
            _ => return None,
        };
        Some((status, SignalInfo::child(code, child.pid, 0, value as i32)))
    }
}

impl Kernel<'_> {
    pub(super) fn wait(&mut self, id: bool, a: [usize; 6]) -> Result<usize> {
        let mut request = Wait::from_args(id, a, self.process().pgid)?;
        let nonblocking = if let Which::PidFd(fd) = request.which {
            let (pid, nonblocking) = self.pidfd_target(fd)?;
            request.which = Which::Pid(pid);
            nonblocking
        } else {
            false
        };
        let mut eligible = false;
        for i in 0..self.tasks.len() {
            let child = &self.tasks[i];
            if child.state == State::Free || !child.leader() {
                continue;
            }
            let process = &self.processes[child.group];
            if !request.eligible(self.process().pid, self.task().tid, process) {
                continue;
            }
            eligible = true;
            let Some((status, info)) = request.report(process, child.state) else {
                continue;
            };
            let pid = process.pid;
            let mut usage = self.process_usage(child.group);
            usage.add(process.children);
            // Validate both outputs before consuming any event, including
            // a stop or continue notification that cannot be regenerated.
            if request.out != 0 {
                self.check_write(request.out, if id { 128 } else { 4 })?;
            }
            if request.usage != 0 {
                self.check_write(request.usage, 144)?;
                self.copyout(request.usage, &usage.rusage())?;
            }
            if request.out != 0 {
                if id {
                    self.copyout(request.out, &info.encode())?;
                } else {
                    self.copyout(request.out, &status.to_le_bytes())?;
                }
            }
            if request.flags & NOWAIT == 0 {
                if matches!(self.tasks[i].state, State::Zombie(_)) && request.flags & EXITED != 0 {
                    self.process_mut().children.add(usage);
                    self.reap_zombie(i);
                } else {
                    self.processes[self.tasks[i].group].stop_event = None;
                }
            }
            return Ok(if id { 0 } else { pid as usize });
        }
        if !eligible {
            return Err(ECHILD);
        }
        if request.flags & NOHANG == 0 {
            return Err(if nonblocking { 11 } else { RETRY });
        }
        if id && request.out != 0 {
            self.copyout(request.out, &[0; 128])?;
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waitid_uses_distinct_selector_and_event_masks() {
        let req = Wait::from_args(true, [3, 7, 0, 4, 0, 0], 11).unwrap();
        assert_eq!(req.which, Which::PidFd(7));
        let mut child = Process::new(0, 0);
        child.pid = 15;
        child.ppid = 4;
        child.pgid = 11;
        let state = State::Live;
        let req = Wait::from_args(true, [2, 0, 0, 2 | 8, 0, 0], 11).unwrap();
        assert!(req.eligible(4, 4, &child));
        assert!(!req.eligible(11, 11, &child));
        child.stop_event = Some((19 << 8) | 127);
        let (s, i) = req.report(&child, state).unwrap();
        assert_eq!(s, 0x137f);
        assert_eq!(i.code, 5);
        assert_eq!(i.payload[8], 19);
        child.stop_event = Some(0xffff);
        let (s, i) = req.report(&child, state).unwrap();
        assert_eq!((s, i.code, i.payload[8]), (0xffff, 6, 18));
        assert!(Wait::from_args(true, [0, 0, 0, 1, 0, 0], 11).is_err());
        assert!(Wait::from_args(true, [1, 0, 0, 4, 0, 0], 11).is_err());
        assert!(Wait::from_args(false, [0, 0, 4, 0, 0, 0], 11).is_err());
    }

    #[test]
    fn waitid_returns_child_info_while_wait4_reports_encoded_status() {
        let mut child = Process::new(0, 0);
        child.pid = 9;
        child.ppid = 3;
        let state = State::Zombie(37 << 8);
        let req = Wait::from_args(true, [1, 9, 0, (NOWAIT | EXITED) as usize, 0, 0], 5).unwrap();
        let (s, i) = req.report(&child, state).unwrap();
        assert_eq!(s, 37 << 8);
        assert_eq!(
            (i.code, i.signal, i.payload[0], i.payload[8]),
            (1, 17, 9, 37)
        );
        let state = State::Zombie(15);
        let (s, i) = req.report(&child, state).unwrap();
        assert_eq!((s, i.code, i.payload[8]), (15, 2, 15));
        assert!(
            Wait::from_args(false, [usize::MAX, 0, 0, 0, 0, 0], 5)
                .unwrap()
                .eligible(3, 3, &child)
        );
        assert!(
            !Wait::from_args(false, [0, 0, 0, 0, 0, 0], 5)
                .unwrap()
                .eligible(3, 3, &child)
        );
    }
}
