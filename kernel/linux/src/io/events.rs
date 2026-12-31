//! Syscall ABI for Linux anonymous event descriptors.
use super::{EINVAL, Kernel};
use crate::{RETRY, memory, system::RelativeTimeout};
use keruba_linux::{
    fd::{
        self, EventTarget, Target,
        event::{Control, Delivery, Event, MAX_WATCHES},
    },
    vfs::Result,
};

const EFAULT: i32 = 14;
const EPERM: i32 = 1;
const ESPIPE: i32 = 29;
// x86-64 deliberately uses the packed ABI; AArch64 aligns data to 8 bytes.
const DATA_OFFSET: usize = if cfg!(keruba_x86) { 4 } else { 8 };
const EVENT_SIZE: usize = DATA_OFFSET + 8;

#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod tests;

impl Kernel<'_> {
    pub(crate) fn refresh_events(&mut self) {
        if !self.files.has_event_watches() {
            return;
        }
        let mut observed = [None; fd::MAX_OFD];
        for (ofd, target) in self.files.event_watch_targets() {
            if observed[ofd].is_none() {
                observed[ofd] = Some(self.ready_target(target).unwrap_or(fd::POLLERR));
            }
        }
        self.files.observe_events(&observed);
    }

    fn epoll_ctl(&mut self, a: [usize; 6]) -> Result<usize> {
        let op = match a[1] as i32 {
            1 | 3 => {
                let mut raw = [0; EVENT_SIZE];
                self.copyin(a[3], &mut raw)?;
                let event = Event {
                    mask: u32::from_le_bytes(raw[..4].try_into().unwrap()),
                    data: u64::from_le_bytes(raw[DATA_OFFSET..].try_into().unwrap()),
                };
                if a[1] as i32 == 1 {
                    Control::Add(event)
                } else {
                    Control::Modify(event)
                }
            }
            2 => Control::Delete,
            _ => return Err(EINVAL),
        };
        let epfd = a[0] as i32;
        let fd = a[2] as i32;
        self.fd_target(epfd)?;
        let target = self.fd_target(fd)?;
        if self.files.getfl(&self.task().fds, fd)? & super::O_PATH != 0 {
            return Err(super::EBADF);
        }
        if matches!(target, Target::File(_))
            && !self.is_tty(target)?
            && !matches!(self.device(target)?, Some((1, 8 | 9)))
        {
            return Err(EPERM);
        }
        self.refresh_events();
        let ready = self.ready_target(target)?;
        self.files
            .epoll_ctl(&self.tasks[self.current].fds, epfd, fd, op, ready)?;
        Ok(0)
    }

    fn epoll_wait(&mut self, a: [usize; 6], timeout: RelativeTimeout) -> Result<usize> {
        self.poll_mask(a[4], a[5])?;
        let max = a[2] as i32;
        if max <= 0 || max as usize > i32::MAX as usize / EVENT_SIZE {
            return Err(EINVAL);
        }
        let max = max as usize;
        if a[1]
            .checked_add(max * EVENT_SIZE)
            .is_none_or(|end| end > memory::USER_LIMIT)
        {
            return Err(EFAULT);
        }
        let poller = self.files.epoll_id(&self.task().fds, a[0] as i32)?;
        let expired = self.sleep_deadline(timeout)?;
        self.refresh_events();
        let mut events = [Delivery::default(); MAX_WATCHES];
        let count = self
            .files
            .epoll_ready(poller, &mut events[..max.min(MAX_WATCHES)]);
        if count == 0 {
            return if expired { Ok(0) } else { Err(RETRY) };
        }
        for (i, delivery) in events[..count].iter().enumerate() {
            let at = a[1] + i * EVENT_SIZE;
            let event = delivery.event;
            let write = self
                .check_write(at, EVENT_SIZE)
                .and_then(|()| self.copyout(at, &event.mask.to_le_bytes()))
                .and_then(|()| self.copyout(at + DATA_OFFSET, &event.data.to_le_bytes()));
            if let Err(err) = write {
                self.files.epoll_delivered(poller, &events[..i]);
                return if i == 0 { Err(err) } else { Ok(i) };
            }
        }
        self.files.epoll_delivered(poller, &events[..count]);
        Ok(count)
    }

    pub(crate) fn event_call(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        let fds = &mut self.tasks[self.current].fds;
        match num {
            19 => self
                .files
                .eventfd2(fds, a[0] as u32, a[1] as u32)
                .map(|fd| fd as usize),
            20 => self
                .files
                .epoll_create1(fds, a[0] as u32)
                .map(|fd| fd as usize),
            21 => self.epoll_ctl(a),
            22 | 441 => {
                let timeout = if num == 22 {
                    RelativeTimeout::Milliseconds(a[3] as i32)
                } else {
                    RelativeTimeout::Timespec(a[3])
                };
                let result = self.epoll_wait(a, timeout);
                self.complete_poll(result)
            }
            _ => unreachable!(),
        }
    }

    pub(super) fn transfer_event(
        &mut self,
        event: EventTarget,
        pos: Option<u64>,
        flags: u32,
        num: usize,
        iov: &[(usize, usize)],
    ) -> Result<usize> {
        if pos.is_some() {
            return Err(ESPIPE);
        }
        if !matches!(event, EventTarget::Counter(_)) {
            return Err(EINVAL);
        }
        if iov.iter().any(|&(_, length)| length > isize::MAX as usize) {
            return Err(EINVAL);
        }
        if num == 64 || num == 66 {
            let mut done = 0;
            for &(address, length) in iov {
                if num == 66 && length == 0 {
                    continue;
                }
                let result = if length == 8 {
                    let mut raw = [0; 8];
                    self.copyin(address, &mut raw)
                        .and_then(|()| self.files.event_write(event, u64::from_le_bytes(raw)))
                } else {
                    Err(EINVAL)
                };
                if let Err(error) = result {
                    return if done != 0 {
                        Ok(done)
                    } else {
                        self.transfer_result(Err(error), flags)
                    };
                }
                done += 8;
            }
            return Ok(done);
        }
        if iov.iter().map(|&(_, length)| length.min(8)).sum::<usize>() < 8 {
            return Err(EINVAL);
        }
        let mut bytes = 0;
        for &(address, length) in iov {
            let count = length.min(8 - bytes);
            self.check_write(address, count)?;
            bytes += count;
            if bytes == 8 {
                break;
            }
        }
        let value = match self.files.event_read(event) {
            Ok(value) => value.to_le_bytes(),
            Err(error) => return self.transfer_result(Err(error), flags),
        };
        let mut copied = 0;
        for &(address, length) in iov {
            let count = length.min(8 - copied);
            self.copyout(address, &value[copied..copied + count])?;
            copied += count;
            if copied == 8 {
                break;
            }
        }
        Ok(8)
    }
}
