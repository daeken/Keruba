//! Proc records can subscribe to a change sequence. Each open description
//! acknowledges its own source when it reports a poll event.
use super::{Delivery, EventTarget, Fds, Files, POLLERR, POLLIN, POLLOUT, Result, Target};

const POLLPRI: u16 = 0x2;
const POLLRDNORM: u16 = 0x40;
const POLLWRNORM: u16 = 0x100;
const CHANGED: u16 = POLLPRI | POLLERR;

#[derive(Clone, Copy)]
pub enum ProcSource {
    Mounts,
    Hostname,
}

#[derive(Clone, Copy, Default)]
pub struct ProcEpochs {
    pub mounts: u64,
    pub hostname: u64,
}

impl ProcEpochs {
    fn get(self, source: ProcSource) -> u64 {
        match source {
            ProcSource::Mounts => self.mounts,
            ProcSource::Hostname => self.hostname,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ProcWatch {
    source: ProcSource,
    seen: u64,
}

impl ProcWatch {
    fn ready(self, epochs: ProcEpochs) -> u16 {
        let extra = if self.seen != epochs.get(self.source) {
            CHANGED
        } else if matches!(self.source, ProcSource::Hostname) {
            POLLOUT | POLLWRNORM
        } else {
            0
        };
        POLLIN | POLLRDNORM | extra
    }

    fn acknowledge(&mut self, epochs: ProcEpochs) {
        self.seen = epochs.get(self.source);
    }
}

impl Files {
    pub fn watch_proc(
        &mut self,
        fds: &Fds,
        fd: i32,
        source: ProcSource,
        epochs: ProcEpochs,
    ) -> Result<()> {
        self.entry_mut(fds, fd)?.proc_watch = Some(ProcWatch {
            source,
            seen: epochs.get(source),
        });
        Ok(())
    }

    pub fn proc_poll(&mut self, fds: &Fds, fd: i32, epochs: ProcEpochs) -> Result<Option<u16>> {
        Ok(self.entry_mut(fds, fd)?.proc_watch.as_mut().map(|watch| {
            let mask = watch.ready(epochs);
            watch.acknowledge(epochs);
            mask
        }))
    }

    pub fn proc_poll_fd(&self, fds: &Fds, fd: i32, epochs: ProcEpochs) -> Result<Option<u16>> {
        Ok(self
            .entry(fds, fd)?
            .proc_watch
            .map(|watch| watch.ready(epochs)))
    }

    pub fn proc_poll_watch(&self, slot: usize, epochs: ProcEpochs) -> Option<u16> {
        self.ofds[self.events.watch_ofd(slot)]
            .as_ref()
            .and_then(|ofd| ofd.proc_watch)
            .map(|watch| watch.ready(epochs))
    }

    pub fn proc_poll_delivered(&mut self, events: &[Delivery], pid: i32, epochs: ProcEpochs) {
        for event in events {
            self.acknowledge_proc_poll(*event, pid, epochs);
        }
    }

    pub fn proc_poll_poller(&mut self, poller: usize, pid: i32, epochs: ProcEpochs) {
        if let Some(event) = self.first_ready(poller, pid) {
            self.acknowledge_proc_poll(event, pid, epochs);
        }
    }

    // Polling an epoll descriptor probes the first ready child. A proc
    // record consumes its exceptional condition at that probe;
    // a child watching ordinary readability can still be drained later.
    fn acknowledge_proc_poll(&mut self, mut event: Delivery, pid: i32, epochs: ProcEpochs) {
        loop {
            let ofd = self.ofds[self.events.delivered_ofd(&event)]
                .as_mut()
                .expect("live epoll delivery");
            if let Some(watch) = ofd.proc_watch.as_mut() {
                watch.acknowledge(epochs);
                return;
            }
            let Target::Event(EventTarget::Poller(poller)) = ofd.target else {
                return;
            };
            let Some(child) = self.first_ready(poller, pid) else {
                return;
            };
            event = child;
        }
    }

    fn first_ready(&self, poller: usize, pid: i32) -> Option<Delivery> {
        let mut events = [Delivery::default()];
        (self.events.deliveries(poller, Some(pid), &mut events) != 0).then_some(events[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fd::{
        FileLimit,
        event::{Control, Event, MAX_WATCHES},
    };

    const READABLE: u16 = POLLIN | POLLRDNORM;
    const HOSTNAME_IDLE: u16 = READABLE | POLLOUT | POLLWRNORM;

    fn epochs(mounts: u64, hostname: u64) -> ProcEpochs {
        ProcEpochs { mounts, hostname }
    }

    #[test]
    fn mount_events_are_shared_by_duplicates_and_independent_across_opens() {
        let mut files = Files::new();
        let mut fds = Fds::new();
        let first = files
            .install(&mut fds, FileLimit::INITIAL, Target::Console, 0, false)
            .unwrap();
        let second = files
            .install(&mut fds, FileLimit::INITIAL, Target::Console, 0, false)
            .unwrap();
        for fd in [first, second] {
            files
                .watch_proc(&fds, fd, ProcSource::Mounts, epochs(1, 0))
                .unwrap();
        }
        let alias = files.dup(&mut fds, FileLimit::INITIAL, first).unwrap();
        assert_eq!(
            files.proc_poll(&fds, first, epochs(1, 0)).unwrap(),
            Some(READABLE)
        );
        assert_eq!(
            files.proc_poll(&fds, alias, epochs(2, 0)).unwrap(),
            Some(READABLE | CHANGED)
        );
        assert_eq!(
            files.proc_poll(&fds, first, epochs(2, 0)).unwrap(),
            Some(READABLE)
        );

        let epfd = files
            .epoll_create1(&mut fds, FileLimit::INITIAL, 0)
            .unwrap();
        let epoll = files.epoll_id(&fds, epfd).unwrap();
        let interest = Event {
            mask: u32::from(POLLPRI),
            data: 2,
        };
        files
            .epoll_ctl(
                &fds,
                epfd,
                second,
                Control::Add(interest),
                (READABLE | CHANGED).into(),
                None,
            )
            .unwrap();
        let mut events = [Delivery::default(); 1];
        assert_eq!(files.epoll_ready(epoll, None, &mut events), 1);
        assert_eq!(events[0].event.mask, u32::from(CHANGED));
        files.proc_poll_delivered(&events, 1, epochs(2, 0));
        assert_eq!(
            files.proc_poll(&fds, second, epochs(2, 0)).unwrap(),
            Some(READABLE)
        );
    }

    #[test]
    fn hostname_and_mount_events_have_independent_sequences() {
        let mut files = Files::new();
        let mut fds = Fds::new();
        let mounts = files
            .install(&mut fds, FileLimit::INITIAL, Target::Console, 0, false)
            .unwrap();
        let hostname = files
            .install(&mut fds, FileLimit::INITIAL, Target::Console, 0, false)
            .unwrap();
        let other = files
            .install(&mut fds, FileLimit::INITIAL, Target::Console, 0, false)
            .unwrap();
        let alias = files.dup(&mut fds, FileLimit::INITIAL, hostname).unwrap();
        files
            .watch_proc(&fds, mounts, ProcSource::Mounts, epochs(0, 0))
            .unwrap();
        for fd in [hostname, other] {
            files
                .watch_proc(&fds, fd, ProcSource::Hostname, epochs(0, 0))
                .unwrap();
        }
        assert_eq!(
            files.proc_poll_fd(&fds, hostname, epochs(1, 0)).unwrap(),
            Some(HOSTNAME_IDLE)
        );
        assert_eq!(
            files.proc_poll_fd(&fds, mounts, epochs(0, 1)).unwrap(),
            Some(READABLE)
        );

        let epfd = files
            .epoll_create1(&mut fds, FileLimit::INITIAL, 0)
            .unwrap();
        let poller = files.epoll_id(&fds, epfd).unwrap();
        let interest = Control::Add(Event {
            mask: u32::from(POLLPRI),
            data: 17,
        });
        files
            .epoll_ctl(&fds, epfd, hostname, interest, HOSTNAME_IDLE.into(), None)
            .unwrap();
        let mut event = [Delivery::default()];
        refresh(&mut files, epochs(1, 0));
        assert_eq!(files.epoll_ready(poller, Some(1), &mut event), 0);
        refresh(&mut files, epochs(1, 1));
        assert_eq!(files.epoll_ready(poller, Some(1), &mut event), 1);
        assert_eq!(
            event[0].event,
            Event {
                mask: u32::from(CHANGED),
                data: 17
            }
        );
        files.proc_poll_delivered(&event, 1, epochs(1, 1));
        files.epoll_delivered(poller, &event);
        assert_eq!(
            files.proc_poll(&fds, alias, epochs(1, 1)).unwrap(),
            Some(HOSTNAME_IDLE)
        );
        assert_eq!(
            files.proc_poll(&fds, mounts, epochs(1, 1)).unwrap(),
            Some(READABLE | CHANGED)
        );
        assert_eq!(
            files.proc_poll(&fds, other, epochs(1, 1)).unwrap(),
            Some(READABLE | CHANGED)
        );
        refresh(&mut files, epochs(1, 1));
        assert_eq!(files.epoll_ready(poller, Some(1), &mut event), 0);
    }

    fn refresh(files: &mut Files, epochs: ProcEpochs) {
        let mut observed = [None; MAX_WATCHES];
        for (slot, _, _) in files.event_watch_targets() {
            observed[slot] = files.proc_poll_watch(slot, epochs).map(Into::into);
        }
        files.observe_events(&observed);
    }

    #[test]
    fn outer_epoll_consumes_proc_priority_but_keeps_the_inner_read_notification() {
        nested_delivery(ProcSource::Mounts, READABLE);
        nested_delivery(ProcSource::Hostname, HOSTNAME_IDLE);
    }

    fn nested_delivery(source: ProcSource, idle: u16) {
        let mut files = Files::new();
        let mut fds = Fds::new();
        let proc = files
            .install(&mut fds, FileLimit::INITIAL, Target::Console, 0, false)
            .unwrap();
        files.watch_proc(&fds, proc, source, epochs(0, 0)).unwrap();
        let inner = files
            .epoll_create1(&mut fds, FileLimit::INITIAL, 0)
            .unwrap();
        let outer = files
            .epoll_create1(&mut fds, FileLimit::INITIAL, 0)
            .unwrap();
        let inner_id = files.epoll_id(&fds, inner).unwrap();
        let outer_id = files.epoll_id(&fds, outer).unwrap();
        let watch = |flags| {
            Control::Add(Event {
                mask: u32::from(POLLIN) | flags,
                data: 1,
            })
        };
        files
            .epoll_ctl(&fds, inner, proc, watch(1 << 31), idle.into(), None)
            .unwrap();
        files
            .epoll_ctl(&fds, outer, inner, watch(0), POLLIN.into(), None)
            .unwrap();

        let mut event = [Delivery::default()];
        assert_eq!(files.epoll_ready(inner_id, Some(1), &mut event), 1);
        files.epoll_delivered(inner_id, &event);
        assert_eq!(files.epoll_ready(outer_id, Some(1), &mut event), 0);

        for epoch in 1..=2 {
            let epochs = match source {
                ProcSource::Mounts => epochs(epoch, 0),
                ProcSource::Hostname => epochs(0, epoch),
            };
            refresh(&mut files, epochs);
            assert_eq!(files.epoll_ready(outer_id, Some(1), &mut event), 1);
            files.proc_poll_delivered(&event, 1, epochs);
            files.epoll_delivered(outer_id, &event);
            refresh(&mut files, epochs);
            assert_eq!(files.epoll_ready(inner_id, Some(1), &mut event), 1);
            // The namespace change woke the edge-triggered inner watch.
            // The outer poll already consumed the OFD's exceptional bits.
            assert_eq!(event[0].event.mask, u32::from(POLLIN));
            files.epoll_delivered(inner_id, &event);
            assert_eq!(files.epoll_ready(outer_id, Some(1), &mut event), 0);
        }
    }
}
