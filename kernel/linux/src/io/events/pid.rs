//! Process descriptors refer to immutable PIDs, independent of task slots.
use super::{EINVAL, Kernel};
use crate::State;
use keruba_linux::{
    fd::{self, EventTarget, Target},
    signal::SignalInfo,
    vfs::Result,
};

const EBADF: i32 = 9;
const ESRCH: i32 = 3;
const EPERM: i32 = 1;
const SI_TKILL: i32 = -6;
const POLLRDNORM: u16 = 0x40;

impl Kernel<'_> {
    fn pidfd_state(&self, pid: i32) -> Option<State> {
        self.tasks
            .iter()
            .find(|task| task.state != State::Free && task.pid == pid)
            .map(|task| task.state)
    }

    pub(in crate::io) fn pidfd_ready(&self, id: usize) -> Result<u16> {
        let pid = self.files.pidfd_pid(id)?;
        let readable = fd::POLLIN | POLLRDNORM;
        Ok(match self.pidfd_state(pid) {
            None => readable | fd::POLLHUP,
            Some(State::Zombie(_)) => readable,
            Some(_) => 0,
        })
    }

    pub(crate) fn pidfd_target(&self, fd: i32) -> Result<(i32, bool)> {
        let Target::Event(EventTarget::Pid(id)) = self.fd_target(fd)? else {
            return Err(EBADF);
        };
        let flags = self.files.getfl(&self.task().fds, fd)?;
        Ok((self.files.pidfd_pid(id)?, flags & fd::O_NONBLOCK != 0))
    }

    pub(in crate::io) fn pidfd_open(&mut self, pid: i32, flags: u32) -> Result<usize> {
        if pid <= 0 || flags & !fd::O_NONBLOCK != 0 {
            return Err(EINVAL);
        }
        if self.pidfd_state(pid).is_none() {
            return Err(ESRCH);
        }
        self.files
            .pidfd_open(&mut self.tasks[self.current].fds, pid, flags)
            .map(|fd| fd as usize)
    }

    pub(in crate::io) fn pidfd_send_signal(&mut self, a: [usize; 6]) -> Result<usize> {
        let number = a[1] as u32;
        if a[3] as u32 != 0 || number > 64 {
            return Err(EINVAL);
        }
        let (pid, _) = self.pidfd_target(a[0] as i32)?;
        let caller = self.task().pid;
        let signal = number as u8;
        let info = if a[2] == 0 {
            SignalInfo::user(signal, 0, caller, 0)
        } else {
            // Native LP64 kernel_siginfo has a 16-byte header and a 32-byte union.
            let mut raw = [0; 48];
            self.copyin(a[2], &mut raw)?;
            if u32::from_le_bytes(raw[..4].try_into().unwrap()) != number {
                return Err(EINVAL);
            }
            let code = i32::from_le_bytes(raw[8..12].try_into().unwrap());
            if (code >= 0 || code == SI_TKILL) && caller != pid {
                return Err(EPERM);
            }
            let mut info = SignalInfo::new(signal, code);
            info.errno = i32::from_le_bytes(raw[4..8].try_into().unwrap());
            info.payload[..32].copy_from_slice(&raw[16..]);
            info
        };
        // Use the same permission, existence, and signal-queue path as kill().
        self.send(pid, info)?;
        Ok(0)
    }
}
