//! Anonymous event descriptors and bounded epoll interest lists.
use super::{EAGAIN, EBADF, EINVAL, ENFILE, POLLERR, POLLHUP, POLLIN, POLLOUT, Result};

const MAX_COUNTERS: usize = 32;
const MAX_POLLERS: usize = 16;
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
}

impl EventTarget {
    pub const fn proc_name(self) -> &'static [u8] {
        match self {
            Self::Counter(_) => b"anon_inode:[eventfd]",
            Self::Poller(_) => b"anon_inode:[eventpoll]",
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
}

#[derive(Clone, Copy)]
struct Watch {
    owner: usize,
    key: Key,
    nested: Option<usize>,
    event: Event,
    ready: u16,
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

    fn available(self) -> bool {
        self.enabled && self.pending && self.ready != 0
    }
}

pub(super) struct Events {
    counters: [Option<Counter>; MAX_COUNTERS],
    cursor: [Option<usize>; MAX_POLLERS],
    watches: [Option<Watch>; MAX_WATCHES],
    watch_count: usize,
    nested_count: usize,
}

impl Events {
    pub(super) const fn new() -> Self {
        Self {
            counters: [None; MAX_COUNTERS],
            cursor: [None; MAX_POLLERS],
            watches: [None; MAX_WATCHES],
            watch_count: 0,
            nested_count: 0,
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

    pub(super) fn release(&mut self, ofd: usize, event: Option<EventTarget>) {
        if self.has_watches() {
            for slot in &mut self.watches {
                if slot.is_some_and(|w| {
                    w.key.ofd == ofd || event == Some(EventTarget::Poller(w.owner))
                }) {
                    self.nested_count -= usize::from(slot.take().unwrap().nested.is_some());
                    self.watch_count -= 1;
                }
            }
            self.refresh_nested(0);
        }
        match event {
            Some(EventTarget::Counter(id)) => self.counters[id] = None,
            Some(EventTarget::Poller(id)) => self.cursor[id] = None,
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

    pub(super) fn ready(&self, target: EventTarget) -> u16 {
        match target {
            EventTarget::Counter(id) => self.counters[id].map_or(0, Counter::ready),
            EventTarget::Poller(id) => {
                if self.readable_pollers() & (1 << id) != 0 {
                    POLLIN
                } else {
                    0
                }
            }
        }
    }

    pub(super) fn has_watches(&self) -> bool {
        self.watch_count != 0
    }

    pub(super) fn external_watches(&self) -> impl Iterator<Item = usize> + '_ {
        self.watches
            .iter()
            .flatten()
            .filter_map(|w| w.nested.is_none().then_some(w.key.ofd))
    }

    pub(super) fn control(
        &mut self,
        owner: usize,
        key: Key,
        nested: Option<usize>,
        op: Control,
        ready: u16,
    ) -> Result<()> {
        if nested == Some(owner) {
            return Err(EINVAL);
        }
        let slot = self
            .watches
            .iter()
            .position(|w| w.is_some_and(|w| w.owner == owner && w.key == key));
        let (slot, event) = match op {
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
                (free, event)
            }
            Control::Delete => {
                let old = self.watches[slot.ok_or(2)?].take().unwrap();
                self.nested_count -= usize::from(old.nested.is_some());
                self.watch_count -= 1;
                self.refresh_nested(0);
                return Ok(());
            }
            Control::Modify(event) => {
                if event.mask & EPOLLEXCLUSIVE != 0 {
                    return Err(EINVAL);
                }
                let slot = slot.ok_or(2)?;
                if self.watches[slot].is_some_and(Watch::exclusive) {
                    return Err(EINVAL);
                }
                (slot, event)
            }
        };
        let mut watch = Watch {
            owner,
            key,
            nested,
            event,
            ready: 0,
            pending: false,
            enabled: true,
        };
        let pending = watch.observe(ready, 0, &mut false);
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

    pub(super) fn observe(&mut self, observations: &[Option<u16>; super::MAX_OFD]) {
        let mut exclusive = [false; super::MAX_OFD];
        let mut pending = 0;
        for watch in self.watches.iter_mut().flatten() {
            let ofd = watch.key.ofd;
            if watch.nested.is_none()
                && let Some(ready) = observations[ofd]
                && watch.observe(ready, 0, &mut exclusive[ofd])
            {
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

    pub(super) fn deliveries(&self, owner: usize, out: &mut [Delivery]) -> usize {
        let start = self.cursor[owner].expect("open epoll descriptor");
        let mut count = 0;
        for slot in (start..MAX_WATCHES).chain(0..start) {
            if count == out.len() {
                break;
            }
            if let Some(w) = self.watches[slot]
                && w.owner == owner
                && w.available()
            {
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
}

#[cfg(test)]
mod tests;
