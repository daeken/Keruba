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
            .find(|task| task.state != State::Free && task.leader() && task.tid == pid)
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

    // Linux UAPI include/uapi/linux/pidfd.h. PID and credentials are
    // unconditional. Extensions are marked only when data is available.
    pub(in crate::io) fn pidfd_info(
        &mut self,
        id: usize,
        request: u32,
        arg: usize,
    ) -> Result<usize> {
        let size = ((request >> 16) & 0x3fff) as usize;
        if size < 64 {
            return Err(EINVAL);
        }
        let mut mask = [0; 8];
        self.copyin(arg, &mut mask)?;
        let pid = self.files.pidfd_pid(id)?;
        let task = self
            .tasks
            .iter()
            .find(|task| task.state != State::Free && task.leader() && task.tid == pid)
            .ok_or(ESRCH)?;
        #[cfg(feature = "large-root")]
        let group = self.processes[task.group]
            .cgroup
            .or_else(|| self.fs.cgroup_root())
            .and_then(|node| self.fs.stat(node).ok())
            .map(|stat| stat.ino);
        #[cfg(not(feature = "large-root"))]
        let group = None;
        let data = pid_info(
            task.group.pid,
            self.processes[task.group].ppid,
            group,
            task.state,
            u64::from_le_bytes(mask),
        );
        // The 64-byte and 72-byte layouts share a prefix. As with statx,
        // callers check the mask before consuming any optional field.
        self.copyout(arg, &data[..size.min(data.len())])?;
        Ok(0)
    }

    pub(crate) fn pidfd_target(&self, fd: i32) -> Result<(i32, bool)> {
        let Target::Event(EventTarget::Pid(id)) = self.fd_target(fd)? else {
            return Err(EBADF);
        };
        let flags = self.files.getfl(self.fds(), fd)?;
        Ok((self.files.pidfd_pid(id)?, flags & fd::O_NONBLOCK != 0))
    }

    pub(in crate::io) fn pidfd_open(&mut self, pid: i32, flags: u32) -> Result<usize> {
        if pid <= 0 || flags & !fd::O_NONBLOCK != 0 {
            return Err(EINVAL);
        }
        if self.pidfd_state(pid).is_none() {
            return Err(ESRCH);
        }
        let limit = self.process().nofile;
        self.files
            .pidfd_open(
                &mut self.tables[self.tasks[self.current].fd_table],
                limit,
                pid,
                flags,
            )
            .map(|fd| fd as usize)
    }

    pub(in crate::io) fn pidfd_send_signal(&mut self, a: [usize; 6]) -> Result<usize> {
        let number = a[1] as u32;
        if a[3] as u32 != 0 || number > 64 {
            return Err(EINVAL);
        }
        let (pid, _) = self.pidfd_target(a[0] as i32)?;
        let caller = self.process().pid;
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

fn pid_info(pid: i32, ppid: i32, group: Option<u64>, state: State, wanted: u64) -> [u8; 72] {
    const PID: u64 = 1;
    const CREDS: u64 = 2;
    const CGROUP: u64 = 4;
    const EXIT: u64 = 8;
    // The single-UID profile has eight zero-valued UID/GID fields.
    let mut data = [0; 72];
    let mut mask = PID | CREDS;
    if let Some(ino) = group {
        mask |= CGROUP;
        data[8..16].copy_from_slice(&ino.to_le_bytes());
    }
    data[16..20].copy_from_slice(&pid.to_le_bytes());
    data[20..24].copy_from_slice(&pid.to_le_bytes());
    data[24..28].copy_from_slice(&ppid.to_le_bytes());
    if let State::Zombie(status) = state
        && wanted & EXIT != 0
    {
        mask |= EXIT;
        data[60..64].copy_from_slice(&status.to_le_bytes());
    }
    data[..8].copy_from_slice(&mask.to_le_bytes());
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pidfd_info_marks_only_fields_with_current_data() {
        let live = pid_info(17, 4, None, State::Live, u64::MAX);
        assert_eq!(&live[..8], &3u64.to_le_bytes());
        assert_eq!(&live[16..28], &[17, 0, 0, 0, 17, 0, 0, 0, 4, 0, 0, 0]);
        assert_eq!(&live[28..], &[0; 44]);
        let zombie = pid_info(23, 1, Some(0x1203), State::Zombie(37 << 8), 8);
        assert_eq!(&zombie[..8], &15u64.to_le_bytes());
        assert_eq!(&zombie[8..16], &0x1203u64.to_le_bytes());
        assert_eq!(&zombie[60..64], &(37u32 << 8).to_le_bytes());
        let requested_pid = pid_info(23, 1, None, State::Zombie(15), 1);
        assert_eq!(requested_pid[0], 3);
        assert_eq!(requested_pid[60], 0);
    }
}
