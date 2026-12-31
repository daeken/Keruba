//! The proc mount records share a namespace sequence. Each open description
//! independently acknowledges that sequence when its poll event is reported.
use super::{Delivery, EventTarget, Fds, Files, POLLERR, POLLIN, Result, Target};

const POLLPRI: u16 = 0x2;
const POLLRDNORM: u16 = 0x40;
const CHANGED: u16 = POLLPRI | POLLERR;

fn ready(seen: u64, epoch: u64) -> u16 {
    POLLIN | POLLRDNORM | if seen != epoch { CHANGED } else { 0 }
}

impl Files {
    pub fn watch_mounts(&mut self, fds: &Fds, fd: i32, epoch: u64) -> Result<()> {
        self.entry_mut(fds, fd)?.mount_epoch = Some(epoch);
        Ok(())
    }

    pub fn mount_poll(&mut self, fds: &Fds, fd: i32, epoch: u64) -> Result<Option<u16>> {
        Ok(self.entry_mut(fds, fd)?.mount_epoch.as_mut().map(|seen| {
            let mask = ready(*seen, epoch);
            *seen = epoch;
            mask
        }))
    }

    pub fn mount_poll_fd(&self, fds: &Fds, fd: i32, epoch: u64) -> Result<Option<u16>> {
        Ok(self
            .entry(fds, fd)?
            .mount_epoch
            .map(|seen| ready(seen, epoch)))
    }

    pub fn mount_poll_watch(&self, slot: usize, epoch: u64) -> Option<u16> {
        self.ofds[self.events.watch_ofd(slot)]
            .as_ref()
            .and_then(|ofd| ofd.mount_epoch)
            .map(|seen| ready(seen, epoch))
    }

    pub fn mount_poll_delivered(&mut self, events: &[Delivery], pid: i32, epoch: u64) {
        for event in events {
            self.acknowledge_mount_poll(*event, pid, epoch);
        }
    }

    pub fn mount_poll_poller(&mut self, poller: usize, pid: i32, epoch: u64) {
        if let Some(event) = self.first_ready(poller, pid) {
            self.acknowledge_mount_poll(event, pid, epoch);
        }
    }

    // Polling an epoll descriptor probes the first ready child. A proc
    // mount record consumes its exceptional condition at that probe;
    // a child watching ordinary readability can still be drained later.
    fn acknowledge_mount_poll(&mut self, mut event: Delivery, pid: i32, epoch: u64) {
        loop {
            let ofd = self.ofds[self.events.delivered_ofd(&event)]
                .as_mut()
                .expect("live epoll delivery");
            if let Some(seen) = ofd.mount_epoch.as_mut() {
                *seen = epoch;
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
    use crate::fd::event::{Control, Event, MAX_WATCHES};

    #[test]
    fn mount_events_are_shared_by_duplicates_and_independent_across_opens() {
        let mut files = Files::new();
        let mut fds = Fds::new();
        let first = files.install(&mut fds, Target::Console, 0, false).unwrap();
        let second = files.install(&mut fds, Target::Console, 0, false).unwrap();
        for fd in [first, second] {
            files.watch_mounts(&fds, fd, 1).unwrap();
        }
        let alias = files.dup(&mut fds, first).unwrap();
        assert_eq!(files.mount_poll(&fds, first, 1).unwrap(), Some(ready(1, 1)));
        assert_eq!(files.mount_poll(&fds, alias, 2).unwrap(), Some(ready(1, 2)));
        assert_eq!(files.mount_poll(&fds, first, 2).unwrap(), Some(ready(2, 2)));

        let epfd = files.epoll_create1(&mut fds, 0).unwrap();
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
                ready(1, 2).into(),
                None,
            )
            .unwrap();
        let mut events = [Delivery::default(); 1];
        assert_eq!(files.epoll_ready(epoll, None, &mut events), 1);
        assert_eq!(events[0].event.mask, u32::from(CHANGED));
        files.mount_poll_delivered(&events, 1, 2);
        assert_eq!(
            files.mount_poll(&fds, second, 2).unwrap(),
            Some(ready(2, 2))
        );
    }

    #[test]
    fn outer_epoll_consumes_mount_priority_but_keeps_the_inner_read_notification() {
        let mut files = Files::new();
        let mut fds = Fds::new();
        let proc = files.install(&mut fds, Target::Console, 0, false).unwrap();
        files.watch_mounts(&fds, proc, 0).unwrap();
        let inner = files.epoll_create1(&mut fds, 0).unwrap();
        let outer = files.epoll_create1(&mut fds, 0).unwrap();
        let inner_id = files.epoll_id(&fds, inner).unwrap();
        let outer_id = files.epoll_id(&fds, outer).unwrap();
        let watch = |flags| {
            Control::Add(Event {
                mask: u32::from(POLLIN) | flags,
                data: 1,
            })
        };
        files
            .epoll_ctl(&fds, inner, proc, watch(1 << 31), ready(0, 0).into(), None)
            .unwrap();
        files
            .epoll_ctl(&fds, outer, inner, watch(0), POLLIN.into(), None)
            .unwrap();

        let mut event = [Delivery::default()];
        assert_eq!(files.epoll_ready(inner_id, Some(1), &mut event), 1);
        files.epoll_delivered(inner_id, &event);
        assert_eq!(files.epoll_ready(outer_id, Some(1), &mut event), 0);

        fn refresh(files: &mut Files, epoch: u64) {
            let mut observed = [None; MAX_WATCHES];
            for (slot, _, _) in files.event_watch_targets() {
                observed[slot] = files.mount_poll_watch(slot, epoch).map(Into::into);
            }
            files.observe_events(&observed);
        }
        for epoch in 1..=2 {
            refresh(&mut files, epoch);
            assert_eq!(files.epoll_ready(outer_id, Some(1), &mut event), 1);
            files.mount_poll_delivered(&event, 1, epoch);
            files.epoll_delivered(outer_id, &event);
            refresh(&mut files, epoch);
            assert_eq!(files.epoll_ready(inner_id, Some(1), &mut event), 1);
            // The namespace change woke the edge-triggered inner watch.
            // The outer poll already consumed the OFD's exceptional bits.
            assert_eq!(event[0].event.mask, u32::from(POLLIN));
            files.epoll_delivered(inner_id, &event);
            assert_eq!(files.epoll_ready(outer_id, Some(1), &mut event), 0);
        }
    }
}
