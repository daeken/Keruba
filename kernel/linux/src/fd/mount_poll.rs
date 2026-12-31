//! The proc mount records share a namespace sequence. Each open description
//! independently acknowledges that sequence when its poll event is reported.
use super::{Delivery, Fds, Files, POLLERR, POLLIN, Result};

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

    pub fn mount_poll_delivered(&mut self, events: &[Delivery], epoch: u64) {
        for event in events {
            if event.event.mask & u32::from(CHANGED) != 0
                && let Some(seen) = self.ofds[self.events.delivered_ofd(event)]
                    .as_mut()
                    .and_then(|ofd| ofd.mount_epoch.as_mut())
            {
                *seen = epoch;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fd::{
        Target,
        event::{Control, Event},
    };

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
        files.mount_poll_delivered(&events, 2);
        assert_eq!(
            files.mount_poll(&fds, second, 2).unwrap(),
            Some(ready(2, 2))
        );
    }
}
