//! Anonymous event descriptors and bounded epoll interest lists.
use super::{EAGAIN, EBADF, EINVAL, ENFILE, POLLERR, POLLHUP, POLLIN, POLLOUT, Result};
use timer::Timer;

mod timer;
pub use timer::{ClockSample, TimerSpec};

const MAX_COUNTERS: usize = 32;
const MAX_POLLERS: usize = 16;
const MAX_SIGNALFDS: usize = 16;
const MAX_TIMERFDS: usize = 32;
const MAX_PIDFDS: usize = 32;
pub const MAX_WATCHES: usize = 128;
const MAX_NESTING: usize = 4;
const EVENTFD_MAX: u64 = u64::MAX - 1;
const EPOLLEXCLUSIVE: u32 = 1 << 28;
const EPOLLWAKEUP: u32 = 1 << 29;
const EPOLLONESHOT: u32 = 1 << 30;
const EPOLLET: u32 = 1 << 31;
const IMPLICIT: u16 = POLLERR | POLLHUP;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventTarget {
    Counter(usize),
    Poller(usize),
    Signal(usize),
    Timer(usize),
    Pid(usize),
    /// A completed, immutable fence, exported after synchronous GPU retirement.
    #[cfg(any(keruba_gv11b_gr, test))]
    SyncFile,
    #[cfg(any(keruba_gv11b_gr, test))]
    NvGpu(crate::nvgpu::Anonymous),
    #[cfg(feature = "large-root")]
    MountContext(usize),
    #[cfg(feature = "disk")]
    Inotify(usize),
}

impl EventTarget {
    pub const fn proc_name(self) -> &'static [u8] {
        match self {
            Self::Counter(_) => b"anon_inode:[eventfd]",
            Self::Poller(_) => b"anon_inode:[eventpoll]",
            Self::Signal(_) => b"anon_inode:[signalfd]",
            Self::Timer(_) => b"anon_inode:[timerfd]",
            Self::Pid(_) => b"anon_inode:[pidfd]",
            #[cfg(any(keruba_gv11b_gr, test))]
            Self::SyncFile => b"anon_inode:[sync_file]",
            #[cfg(any(keruba_gv11b_gr, test))]
            Self::NvGpu(kind) => kind.proc_name(),
            #[cfg(feature = "large-root")]
            Self::MountContext(_) => b"anon_inode:fscontext",
            #[cfg(feature = "disk")]
            Self::Inotify(_) => b"anon_inode:inotify",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Event {
    pub mask: u32,
    pub data: u64,
}

#[derive(Clone, Copy)]
pub enum Control {
    Add(Event),
    Delete,
    Modify(Event),
}

#[derive(Clone, Copy, Default)]
pub struct Delivery {
    pub event: Event,
    slot: usize,
}

#[derive(Clone, Copy, Default)]
pub struct Readiness {
    pub mask: u16,
    pub signals: u8,
}

impl From<u16> for Readiness {
    fn from(mask: u16) -> Self {
        Self { mask, signals: 0 }
    }
}

#[derive(Clone, Copy)]
struct Counter {
    value: u64,
    semaphore: bool,
}

impl Counter {
    fn ready(self) -> u16 {
        (if self.value != 0 { POLLIN } else { 0 })
            | (if self.value < EVENTFD_MAX { POLLOUT } else { 0 })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Key {
    pub(super) ofd: usize,
    pub(super) fd: i32,
    pub(super) single_delivery: bool,
}

#[derive(Clone, Copy)]
struct Watch {
    owner: usize,
    key: Key,
    nested: Option<usize>,
    signal_pid: Option<i32>,
    event: Event,
    ready: u16,
    signals: u8,
    pending: bool,
    enabled: bool,
}

impl Watch {
    fn interests(self) -> u16 {
        self.event.mask as u16 | IMPLICIT
    }

    fn exclusive(self) -> bool {
        self.event.mask & EPOLLEXCLUSIVE != 0
    }

    fn observe(&mut self, ready: u16, wake: u16, exclusive: &mut bool) -> bool {
        let masked = ready & self.interests();
        let triggered = masked != 0
            && self.enabled
            && (masked & !self.ready != 0 || wake & self.interests() != 0)
            && !(self.exclusive() && *exclusive);
        self.ready = masked;
        if masked == 0 {
            self.pending = false;
        } else if triggered {
            self.pending = true;
            *exclusive |= self.exclusive();
        }
        triggered
    }

    fn observe_source(&mut self, ready: Readiness, exclusive: &mut bool) -> bool {
        let wake = if ready.signals > self.signals {
            POLLIN
        } else {
            0
        };
        self.signals = ready.signals;
        self.observe(ready.mask, wake, exclusive)
    }

    fn available(self) -> bool {
        self.enabled && self.pending && self.ready != 0
    }
}

pub(super) struct Events {
    counters: [Option<Counter>; MAX_COUNTERS],
    cursor: [Option<usize>; MAX_POLLERS],
    signal_masks: [Option<u64>; MAX_SIGNALFDS],
    timers: [Option<Timer>; MAX_TIMERFDS],
    pids: [Option<i32>; MAX_PIDFDS],
    timer_count: usize,
    watches: [Option<Watch>; MAX_WATCHES],
    watch_count: usize,
    nested_count: usize,
    signal_count: usize,
}

impl Events {
    pub(super) fn assert_drained(&self) {
        assert!(self.counters.iter().all(Option::is_none));
        assert!(self.cursor.iter().all(Option::is_none));
        assert!(self.signal_masks.iter().all(Option::is_none));
        assert!(self.timers.iter().all(Option::is_none));
        assert!(self.pids.iter().all(Option::is_none));
        assert!(self.watches.iter().all(Option::is_none));
        assert_eq!(
            (
                self.timer_count,
                self.watch_count,
                self.nested_count,
                self.signal_count
            ),
            (0, 0, 0, 0)
        );
    }

    pub(super) const fn new() -> Self {
        Self {
            counters: [None; MAX_COUNTERS],
            cursor: [None; MAX_POLLERS],
            signal_masks: [None; MAX_SIGNALFDS],
            timers: [None; MAX_TIMERFDS],
            pids: [None; MAX_PIDFDS],
            timer_count: 0,
            watches: [None; MAX_WATCHES],
            watch_count: 0,
            nested_count: 0,
            signal_count: 0,
        }
    }

    pub(super) fn counter(&mut self, initial: u32, semaphore: bool) -> Result<EventTarget> {
        let id = self
            .counters
            .iter()
            .position(Option::is_none)
            .ok_or(ENFILE)?;
        self.counters[id] = Some(Counter {
            value: u64::from(initial),
            semaphore,
        });
        Ok(EventTarget::Counter(id))
    }

    pub(super) fn poller(&mut self) -> Result<EventTarget> {
        let id = self.cursor.iter().position(Option::is_none).ok_or(ENFILE)?;
        self.cursor[id] = Some(0);
        Ok(EventTarget::Poller(id))
    }

    pub(super) fn signalfd(&mut self, mask: u64) -> Result<EventTarget> {
        let id = self
            .signal_masks
            .iter()
            .position(Option::is_none)
            .ok_or(ENFILE)?;
        self.signal_masks[id] = Some(mask);
        Ok(EventTarget::Signal(id))
    }

    pub(super) fn signal_mask(&self, id: usize) -> Result<u64> {
        self.signal_masks[id].ok_or(EBADF)
    }

    pub(super) fn set_signal_mask(
        &mut self,
        id: usize,
        ofd: usize,
        pid: i32,
        mask: u64,
    ) -> Result<()> {
        *self.signal_masks[id].as_mut().ok_or(EBADF)? = mask;
        for watch in self.watches.iter_mut().flatten() {
            if watch.key.ofd == ofd && watch.signal_pid == Some(pid) {
                // Linux wakes the registration task's signal wait queue after changing the mask.
                watch.ready = 0;
                watch.signals = 0;
                watch.pending = false;
            }
        }
        Ok(())
    }

    pub(super) fn timerfd(&mut self, clock: i32) -> Result<EventTarget> {
        let timer = Timer::new(clock)?;
        let id = self.timers.iter().position(Option::is_none).ok_or(ENFILE)?;
        self.timers[id] = Some(timer);
        self.timer_count += 1;
        Ok(EventTarget::Timer(id))
    }

    pub(super) fn pidfd(&mut self, pid: i32) -> Result<EventTarget> {
        let id = self.pids.iter().position(Option::is_none).ok_or(ENFILE)?;
        self.pids[id] = Some(pid);
        Ok(EventTarget::Pid(id))
    }

    pub(super) fn pidfd_pid(&self, id: usize) -> Result<i32> {
        self.pids[id].ok_or(EBADF)
    }

    pub(super) fn advance_timers(&mut self, clock: ClockSample) -> u32 {
        let mut wake = 0;
        if self.timer_count != 0 {
            for (id, timer) in self.timers.iter_mut().enumerate() {
                if let Some(timer) = timer
                    && timer.advance(clock)
                {
                    wake |= 1 << id;
                }
            }
        }
        wake
    }

    pub(super) fn set_timer(
        &mut self,
        id: usize,
        flags: u32,
        spec: TimerSpec,
        clock: ClockSample,
    ) -> Result<TimerSpec> {
        self.timers[id]
            .as_mut()
            .ok_or(EBADF)?
            .set(flags, spec, clock)
    }

    pub(super) fn get_timer(&mut self, id: usize, clock: ClockSample) -> Result<TimerSpec> {
        let timer = self.timers[id].as_mut().ok_or(EBADF)?;
        timer.advance(clock);
        Ok(timer.get(clock))
    }

    pub(super) fn read_timer(&mut self, id: usize, clock: ClockSample) -> Result<u64> {
        self.timers[id].as_mut().ok_or(EBADF)?.read(clock)
    }

    pub(super) fn release(&mut self, ofd: usize, event: Option<EventTarget>) {
        if self.has_watches() {
            for slot in &mut self.watches {
                if slot.is_some_and(|w| {
                    w.key.ofd == ofd || event == Some(EventTarget::Poller(w.owner))
                }) {
                    let watch = slot.take().unwrap();
                    self.nested_count -= usize::from(watch.nested.is_some());
                    self.signal_count -= usize::from(watch.signal_pid.is_some());
                    self.watch_count -= 1;
                }
            }
            self.refresh_nested(0);
        }
        match event {
            Some(EventTarget::Counter(id)) => self.counters[id] = None,
            Some(EventTarget::Poller(id)) => self.cursor[id] = None,
            Some(EventTarget::Signal(id)) => self.signal_masks[id] = None,
            Some(EventTarget::Timer(id)) => {
                self.timers[id] = None;
                self.timer_count -= 1;
            }
            Some(EventTarget::Pid(id)) => self.pids[id] = None,
            #[cfg(any(keruba_gv11b_gr, test))]
            Some(EventTarget::SyncFile | EventTarget::NvGpu(_)) => {}
            #[cfg(feature = "large-root")]
            Some(EventTarget::MountContext(_)) => {}
            #[cfg(feature = "disk")]
            Some(EventTarget::Inotify(_)) => {}
            None => {}
        }
    }

    pub(super) fn read(&mut self, id: usize) -> Result<u64> {
        let counter = self.counters[id].as_mut().ok_or(EBADF)?;
        if counter.value == 0 {
            return Err(EAGAIN);
        }
        let value = if counter.semaphore { 1 } else { counter.value };
        counter.value -= value;
        Ok(value)
    }

    pub(super) fn write(&mut self, id: usize, value: u64) -> Result<()> {
        let counter = self.counters[id].as_mut().ok_or(EBADF)?;
        if value == u64::MAX {
            return Err(EINVAL);
        }
        if value > EVENTFD_MAX - counter.value {
            return Err(EAGAIN);
        }
        counter.value += value;
        Ok(())
    }

    pub(super) fn ready(&self, target: EventTarget, pid: Option<i32>) -> u16 {
        match target {
            EventTarget::Counter(id) => self.counters[id].map_or(0, Counter::ready),
            EventTarget::Poller(id) => {
                if self.readable_for(pid) & (1 << id) != 0 {
                    POLLIN
                } else {
                    0
                }
            }
            EventTarget::Signal(_) => 0,
            EventTarget::Timer(id) => self.timers[id].map_or(0, Timer::ready),
            EventTarget::Pid(_) => 0,
            #[cfg(any(keruba_gv11b_gr, test))]
            EventTarget::SyncFile => POLLIN,
            #[cfg(any(keruba_gv11b_gr, test))]
            EventTarget::NvGpu(_) => 0,
            #[cfg(feature = "large-root")]
            EventTarget::MountContext(_) => 0,
            #[cfg(feature = "disk")]
            EventTarget::Inotify(_) => 0,
        }
    }

    pub(super) fn has_watches(&self) -> bool {
        self.watch_count != 0
    }

    pub(super) fn external_watches(
        &self,
    ) -> impl Iterator<Item = (usize, usize, Option<i32>)> + '_ {
        self.watches.iter().enumerate().filter_map(|(slot, watch)| {
            let watch = watch.as_ref()?;
            watch
                .nested
                .is_none()
                .then_some((slot, watch.key.ofd, watch.signal_pid))
        })
    }

    pub(super) fn control(
        &mut self,
        owner: usize,
        key: Key,
        nested: Option<usize>,
        signal_pid: Option<i32>,
        op: Control,
        ready: Readiness,
    ) -> Result<()> {
        if nested == Some(owner) {
            return Err(EINVAL);
        }
        let slot = self
            .watches
            .iter()
            .position(|w| w.is_some_and(|w| w.owner == owner && w.key == key));
        let (slot, event, registration) = match op {
            Control::Add(event) => {
                if event.mask & EPOLLEXCLUSIVE != 0
                    && (nested.is_some()
                        || event.mask
                            & !(u32::from(POLLIN | POLLOUT | IMPLICIT)
                                | EPOLLEXCLUSIVE
                                | EPOLLWAKEUP
                                | EPOLLET)
                            != 0)
                {
                    return Err(EINVAL);
                }
                if slot.is_some() {
                    return Err(17);
                }
                if let Some(child) = nested {
                    self.check_nesting(owner, child)?;
                }
                let free = self.watches.iter().position(Option::is_none).ok_or(28)?;
                self.watch_count += 1;
                self.nested_count += usize::from(nested.is_some());
                self.signal_count += usize::from(signal_pid.is_some());
                (free, event, signal_pid)
            }
            Control::Delete => {
                let old = self.watches[slot.ok_or(2)?].take().unwrap();
                self.nested_count -= usize::from(old.nested.is_some());
                self.signal_count -= usize::from(old.signal_pid.is_some());
                self.watch_count -= 1;
                self.refresh_nested(0);
                return Ok(());
            }
            Control::Modify(event) => {
                if event.mask & EPOLLEXCLUSIVE != 0 {
                    return Err(EINVAL);
                }
                let slot = slot.ok_or(2)?;
                let old = self.watches[slot].unwrap();
                if old.exclusive() {
                    return Err(EINVAL);
                }
                (slot, event, old.signal_pid)
            }
        };
        let mut watch = Watch {
            owner,
            key,
            nested,
            signal_pid: registration,
            event,
            ready: 0,
            signals: 0,
            pending: false,
            enabled: true,
        };
        let pending = watch.observe_source(
            if registration == signal_pid {
                ready
            } else {
                Readiness::default()
            },
            &mut false,
        );
        self.watches[slot] = Some(watch);
        self.refresh_nested(if pending { 1 << owner } else { 0 });
        Ok(())
    }

    fn check_nesting(&self, owner: usize, child: usize) -> Result<()> {
        let mut depths = [0u8; MAX_POLLERS];
        for _ in 0..=MAX_NESTING {
            let mut next = depths;
            for w in self.watches.iter().flatten() {
                if let Some(nested) = w.nested {
                    next[w.owner] = next[w.owner].max(depths[nested] + 1);
                }
            }
            next[owner] = next[owner].max(depths[child] + 1);
            if next == depths {
                return Ok(());
            }
            depths = next;
        }
        Err(40)
    }

    pub(super) fn observe(&mut self, observations: &[Option<Readiness>; MAX_WATCHES]) {
        let mut exclusive = [false; super::MAX_OFD];
        let mut pending = 0;
        for (watch, ready) in self.watches.iter_mut().zip(observations) {
            let (Some(watch), Some(ready)) = (watch, ready) else {
                continue;
            };
            let ofd = watch.key.ofd;
            if watch.observe_source(*ready, &mut exclusive[ofd]) {
                pending |= 1 << watch.owner;
            }
        }
        self.refresh_nested(pending);
    }

    pub(super) fn notify(&mut self, ofd: usize, ready: u16, mask: u16) {
        let mut exclusive = false;
        let mut pending = 0;
        for watch in self
            .watches
            .iter_mut()
            .flatten()
            .filter(|w| w.key.ofd == ofd)
        {
            if watch.observe(ready, mask, &mut exclusive) {
                pending |= 1 << watch.owner;
            }
        }
        self.refresh_nested(pending);
    }

    fn readable_pollers(&self) -> u32 {
        self.watches
            .iter()
            .flatten()
            .filter(|w| w.available())
            .fold(0, |mask, w| mask | (1 << w.owner))
    }

    fn readable_for(&self, pid: Option<i32>) -> u32 {
        if self.signal_count == 0 || pid.is_none() {
            return self.readable_pollers();
        }
        let mut readable = 0;
        for _ in 0..=MAX_NESTING {
            let next = self
                .watches
                .iter()
                .flatten()
                .filter(|w| Self::visible(w, pid, readable))
                .fold(readable, |mask, w| mask | (1 << w.owner));
            if next == readable {
                break;
            }
            readable = next;
        }
        readable
    }

    fn visible(watch: &Watch, pid: Option<i32>, readable: u32) -> bool {
        watch.available()
            && (pid.is_none() || watch.signal_pid.is_none() || watch.signal_pid == pid)
            && watch
                .nested
                .is_none_or(|child| readable & (1 << child) != 0)
    }

    pub(super) fn refresh_nested(&mut self, mut notified: u32) {
        if self.nested_count == 0 {
            return;
        }
        for _ in 0..MAX_NESTING {
            let readable = self.readable_pollers();
            let mut next = 0;
            for watch in self.watches.iter_mut().flatten() {
                if let Some(child) = watch.nested {
                    let ready = if readable & (1 << child) != 0 {
                        POLLIN
                    } else {
                        0
                    };
                    let wake = if notified & (1 << child) != 0 {
                        POLLIN
                    } else {
                        0
                    };
                    if watch.observe(ready, wake, &mut false) {
                        next |= 1 << watch.owner;
                    }
                }
            }
            notified = next;
        }
    }

    pub(super) fn deliveries(&self, owner: usize, pid: Option<i32>, out: &mut [Delivery]) -> usize {
        let start = self.cursor[owner].expect("open epoll descriptor");
        let readable = self.readable_for(pid);
        let mut count = 0;
        let mut delivered = [0u64; super::MAX_OFD.div_ceil(64)];
        for slot in (start..MAX_WATCHES).chain(0..start) {
            if count == out.len() {
                break;
            }
            if let Some(w) = self.watches[slot]
                && w.owner == owner
                && Self::visible(&w, pid, readable)
            {
                if w.key.single_delivery {
                    let word = &mut delivered[w.key.ofd / 64];
                    let bit = 1 << (w.key.ofd % 64);
                    if *word & bit != 0 {
                        continue;
                    }
                    *word |= bit;
                }
                out[count] = Delivery {
                    event: Event {
                        mask: u32::from(w.ready),
                        data: w.event.data,
                    },
                    slot,
                };
                count += 1;
            }
        }
        count
    }

    pub(super) fn delivered(&mut self, owner: usize, events: &[Delivery]) {
        for event in events {
            let watch = self.watches[event.slot]
                .as_mut()
                .expect("delivered epoll interest");
            if watch.event.mask & EPOLLONESHOT != 0 {
                watch.enabled = false;
            }
            if watch.event.mask & EPOLLET != 0 {
                watch.pending = false;
            }
            self.cursor[owner] = Some((event.slot + 1) % MAX_WATCHES);
        }
        self.refresh_nested(0);
    }

    #[cfg(any(feature = "disk", test, keruba_gv11b_gr))]
    pub(super) fn delivered_ofd(&self, event: &Delivery) -> usize {
        self.watch_ofd(event.slot)
    }

    #[cfg(any(feature = "disk", test, keruba_gv11b_gr))]
    pub(super) fn watch_ofd(&self, slot: usize) -> usize {
        self.watches[slot].expect("live epoll watch").key.ofd
    }
}

#[cfg(test)]
mod tests;
