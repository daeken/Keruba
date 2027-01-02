//! Syscall ABI for Linux anonymous event descriptors.
use super::{EINVAL, Kernel};
use crate::{RETRY, State, memory, system::RelativeTimeout};
use keruba_linux::{
    fd::{
        self, EventTarget, Target,
        event::{ClockSample, Control, Delivery, Event, MAX_WATCHES, Readiness, TimerSpec},
    },
    signal::SIGNALFD_RECORD,
    vfs::Result,
};

const EFAULT: i32 = 14;
const EPERM: i32 = 1;
const ESPIPE: i32 = 29;
// x86-64 deliberately uses the packed ABI; AArch64 aligns data to 8 bytes.
const DATA_OFFSET: usize = if cfg!(keruba_x86) { 4 } else { 8 };
const EVENT_SIZE: usize = DATA_OFFSET + 8;
const NS_PER_SEC: u64 = 1_000_000_000;

mod pid;

#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod tests;

impl Kernel<'_> {
    #[cfg(feature = "disk")]
    pub(crate) fn proc_poll_epochs(&self) -> fd::ProcEpochs {
        fd::ProcEpochs {
            mounts: self.mounts.epoch,
            hostname: self.hostname_epoch,
        }
    }

    fn event_clock(&self) -> ClockSample {
        ClockSample {
            monotonic: memory::nanos(),
            realtime_offset: self.realtime_offset,
        }
    }

    pub(crate) fn advance_event_timers(&mut self) {
        self.files.advance_timers(self.event_clock());
    }

    pub(super) fn event_readiness(
        &self,
        event: EventTarget,
        registration: Option<i32>,
    ) -> Result<Readiness> {
        if let EventTarget::Pid(id) = event {
            return self.pidfd_ready(id).map(Readiness::from);
        }
        #[cfg(feature = "disk")]
        if let EventTarget::Inotify(id) = event {
            return Ok(self.inotify_ready(id).into());
        }
        if let EventTarget::Signal(id) = event {
            let mask = self.files.signalfd_mask(id)?;
            let reader = if let Some(pid) = registration {
                self.tasks.iter().find(|task| {
                    task.tid == pid
                        && matches!(task.state, State::Live | State::Stopped | State::Vfork)
                })
            } else {
                Some(self.task())
            };
            let signals = reader.map_or(0, |task| {
                task.signals
                    .signalfd_pending(&self.processes[task.group].dispositions.shared, mask)
            });
            return Ok(Readiness {
                mask: if signals != 0 { fd::POLLIN } else { 0 },
                signals,
            });
        }
        self.files
            .poll_target_for(Target::Event(event), Some(self.task().tid))
            .map(Readiness::from)
    }

    pub(crate) fn refresh_events(&mut self) {
        self.advance_event_timers();
        if !self.files.has_event_watches() {
            return;
        }
        let mut observed = [None; MAX_WATCHES];
        #[cfg(feature = "disk")]
        let epochs = self.proc_poll_epochs();
        for (slot, target, registration) in self.files.event_watch_targets() {
            #[cfg(feature = "xavier-kms")]
            if let Some(ready) = self
                .files
                .input_poll_watch(slot)
                .or_else(|| self.files.drm_poll_watch(slot))
            {
                observed[slot] = Some(ready.into());
                continue;
            }
            #[cfg(feature = "disk")]
            if let Some(ready) = self.files.proc_poll_watch(slot, epochs) {
                observed[slot] = Some(ready.into());
                continue;
            }
            #[cfg(feature = "server-root")]
            if self.device(target) == Ok(Some((1, 11))) {
                observed[slot] = Some(self.files.kmsg_watch(slot).into());
                continue;
            }
            let ready = match target {
                #[cfg(keruba_gv11b_gr)]
                Target::Event(EventTarget::NvGpu(keruba_linux::nvgpu::Anonymous::HostPoll)) => {
                    Ok(self.files.host_poll_watch(slot).into())
                }
                #[cfg(keruba_gv11b_gr)]
                Target::Event(EventTarget::NvGpu(keruba_linux::nvgpu::Anonymous::TsgEvent)) => {
                    Ok(self.files.nvgpu_tsg_event_watch(slot).into())
                }
                Target::Event(event) => self.event_readiness(event, registration),
                _ => self.ready_target(target).map(Readiness::from),
            };
            observed[slot] = Some(ready.unwrap_or_else(|_| Readiness::from(fd::POLLERR)));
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
        if self.files.getfl(self.fds(), fd)? & super::O_PATH != 0 {
            return Err(super::EBADF);
        }
        #[cfg(feature = "disk")]
        let proc_ready = self
            .files
            .proc_poll_fd(self.fds(), fd, self.proc_poll_epochs())?;
        #[cfg(not(feature = "disk"))]
        let proc_ready = None::<u16>;
        #[cfg(feature = "server-root")]
        let proc_ready = if self.device(target)? == Some((1, 11)) {
            Some(self.files.kmsg_poll(self.fds(), fd)?)
        } else {
            proc_ready
        };
        #[cfg(feature = "xavier-kms")]
        let proc_ready = self
            .files
            .input_poll_fd(self.fds(), fd)?
            .or(self.files.drm_poll_fd(self.fds(), fd)?)
            .or(proc_ready);
        // The same poll_event() used by poll(2) drives refresh_events().
        // Weston registers the card with epoll before its first page flip.
        #[cfg(feature = "xavier-kms")]
        let display = self.drm_for(target).is_some();
        #[cfg(not(feature = "xavier-kms"))]
        let display = false;
        if matches!(target, Target::File(_))
            && !display
            && proc_ready.is_none()
            && !self.is_tty(target)?
            && !matches!(self.device(target)?, Some((1, 8 | 9)))
        {
            return Err(EPERM);
        }
        self.refresh_events();
        let ready = match (target, proc_ready) {
            (_, Some(ready)) => ready.into(),
            (Target::Event(event), None) => self.event_readiness(event, None)?,
            _ => self.ready_target(target)?.into(),
        };
        let signal_pid =
            matches!(target, Target::Event(EventTarget::Signal(_))).then_some(self.task().tid);
        self.files.epoll_ctl(
            &self.tables[self.tasks[self.current].fd_table],
            epfd,
            fd,
            op,
            ready,
            signal_pid,
        )?;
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
        let poller = self.files.epoll_id(self.fds(), a[0] as i32)?;
        let expired = self.sleep_deadline(timeout)?;
        self.refresh_events();
        let mut events = [Delivery::default(); MAX_WATCHES];
        let count = self.files.epoll_ready(
            poller,
            Some(self.task().tid),
            &mut events[..max.min(MAX_WATCHES)],
        );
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
                self.epoll_delivered(poller, &events[..i]);
                return if i == 0 { Err(err) } else { Ok(i) };
            }
        }
        self.epoll_delivered(poller, &events[..count]);
        Ok(count)
    }

    fn epoll_delivered(&mut self, poller: usize, events: &[Delivery]) {
        #[cfg(feature = "disk")]
        self.files
            .proc_poll_delivered(events, self.process().pid, self.proc_poll_epochs());
        self.files.epoll_delivered(poller, events);
    }

    pub(crate) fn event_call(&mut self, num: usize, a: [usize; 6]) -> Result<usize> {
        let limit = self.process().nofile;
        let fds = &mut self.tables[self.tasks[self.current].fd_table];
        match num {
            19 => self
                .files
                .eventfd2(fds, limit, a[0] as u32, a[1] as u32)
                .map(|fd| fd as usize),
            20 => self
                .files
                .epoll_create1(fds, limit, a[0] as u32)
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
            74 => self.signalfd4(a),
            85 => self
                .files
                .timerfd_create(fds, limit, a[0] as i32, a[1] as u32)
                .map(|fd| fd as usize),
            86 => self.timerfd_settime(a),
            87 => self.timerfd_gettime(a[0] as i32, a[1]),
            424 => self.pidfd_send_signal(a),
            434 => self.pidfd_open(a[0] as i32, a[1] as u32),
            _ => unreachable!(),
        }
    }

    fn signalfd4(&mut self, a: [usize; 6]) -> Result<usize> {
        if a[2] != 8 {
            return Err(EINVAL);
        }
        let mut mask = [0; 8];
        self.copyin(a[1], &mut mask)?;
        let task = &mut self.tasks[self.current];
        self.files
            .signalfd4(
                &mut self.tables[task.fd_table],
                self.processes[task.group].nofile,
                a[0] as i32,
                u64::from_le_bytes(mask),
                a[3] as u32,
                task.tid,
            )
            .map(|fd| fd as usize)
    }

    fn timerfd_id(&self, fd: i32) -> Result<usize> {
        match self.fd_target(fd)? {
            Target::Event(EventTarget::Timer(id)) => Ok(id),
            _ => Err(EINVAL),
        }
    }

    fn timerfd_settime(&mut self, a: [usize; 6]) -> Result<usize> {
        let mut raw = [0; 32];
        self.copyin(a[2], &mut raw)?;
        let spec = TimerSpec {
            interval: parse_duration(&raw[..16])?,
            value: parse_duration(&raw[16..])?,
        };
        let id = self.timerfd_id(a[0] as i32)?;
        let previous = self
            .files
            .timerfd_settime(id, a[1] as u32, spec, self.event_clock())?;
        if a[3] != 0 {
            self.copyout(a[3], &timer_spec_bytes(previous))?;
        }
        Ok(0)
    }

    fn timerfd_gettime(&mut self, fd: i32, out: usize) -> Result<usize> {
        let id = self.timerfd_id(fd)?;
        let spec = self.files.timerfd_gettime(id, self.event_clock())?;
        self.copyout(out, &timer_spec_bytes(spec))?;
        Ok(0)
    }

    pub(super) fn transfer_event(
        &mut self,
        event: EventTarget,
        pos: Option<u64>,
        flags: u32,
        num: usize,
        iov: &[(usize, usize)],
    ) -> Result<usize> {
        #[cfg(feature = "disk")]
        if let EventTarget::Inotify(id) = event {
            return self.inotify_transfer(id, pos, flags, num, iov);
        }
        if pos.is_some() {
            return Err(ESPIPE);
        }
        if iov.iter().any(|&(_, length)| length > isize::MAX as usize) {
            return Err(EINVAL);
        }
        if num == 64 || num == 66 {
            if !matches!(event, EventTarget::Counter(_)) {
                return Err(EINVAL);
            }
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
        if let EventTarget::Signal(id) = event {
            return self.read_signalfd(id, flags, iov);
        }
        if !matches!(event, EventTarget::Counter(_) | EventTarget::Timer(_)) {
            return Err(EINVAL);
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
        let result = if let EventTarget::Timer(id) = event {
            self.files.timerfd_read(id, self.event_clock())
        } else {
            self.files.event_read(event)
        };
        let value = match result {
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

    fn read_signalfd(&mut self, id: usize, flags: u32, iov: &[(usize, usize)]) -> Result<usize> {
        let total = iov
            .iter()
            .fold(0usize, |total, &(_, len)| total.saturating_add(len));
        if total < SIGNALFD_RECORD {
            return Err(EINVAL);
        }
        let mask = self.files.signalfd_mask(id)?;
        let mut done = 0;
        while total - done >= SIGNALFD_RECORD
            && self
                .task()
                .signals
                .signalfd_pending(&self.process().dispositions.shared, mask)
                != 0
        {
            if let Err(error) = self.signal_buffer(iov, done, &[0; SIGNALFD_RECORD], false) {
                return if done == 0 { Err(error) } else { Ok(done) };
            }
            let signal = self
                .take_matching_signal(mask & self.task().signals.mask())
                .expect("pending blocked signal");
            self.signal_buffer(iov, done, &signal.encode_signalfd(), true)?;
            done += SIGNALFD_RECORD;
        }
        if done == 0 {
            self.transfer_result(Err(super::EAGAIN), flags)
        } else {
            Ok(done)
        }
    }

    fn signal_buffer(
        &mut self,
        iov: &[(usize, usize)],
        mut offset: usize,
        record: &[u8],
        write: bool,
    ) -> Result<()> {
        let mut done = 0;
        for &(start, length) in iov {
            if offset >= length {
                offset -= length;
                continue;
            }
            let n = (length - offset).min(record.len() - done);
            let address = start.checked_add(offset).ok_or(EFAULT)?;
            if write {
                self.copyout(address, &record[done..done + n])?;
            } else {
                self.check_write(address, n)?;
            }
            offset = 0;
            done += n;
            if done == record.len() {
                return Ok(());
            }
        }
        Err(EFAULT)
    }
}

fn parse_duration(bytes: &[u8]) -> Result<u64> {
    let sec = i64::from_le_bytes(bytes[..8].try_into().unwrap());
    let nanos = u64::from_le_bytes(bytes[8..].try_into().unwrap());
    if sec < 0 || nanos >= NS_PER_SEC {
        return Err(EINVAL);
    }
    Ok((sec as u64)
        .saturating_mul(NS_PER_SEC)
        .saturating_add(nanos))
}

fn timer_spec_bytes(spec: TimerSpec) -> [u8; 32] {
    let mut bytes = [0; 32];
    for (raw, nanos) in bytes
        .as_chunks_mut::<16>()
        .0
        .iter_mut()
        .zip([spec.interval, spec.value])
    {
        raw[..8].copy_from_slice(&(nanos / NS_PER_SEC).to_le_bytes());
        raw[8..].copy_from_slice(&(nanos % NS_PER_SEC).to_le_bytes());
    }
    bytes
}
