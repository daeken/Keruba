//! Host1x one-shot events. Each arm watches a threshold on behalf of an
//! open file description. A single poll consumes all posted notifications
//! on that description, leaving its other subscriptions active.
use super::{alloc::vec::Vec, host::Point};
use crate::{
    fd::{MAX_OFD, POLLERR, POLLIN, POLLPRI},
    vfs::Result,
};

struct Watch {
    ofd: usize,
    point: Point,
    posted: u16,
}

#[derive(Default)]
pub struct Notifications {
    watches: Vec<Watch>,
    next_sample: u64,
}

impl Notifications {
    pub fn arm(&mut self, ofd: usize, point: Point, value: u32) -> Result<()> {
        if ofd >= MAX_OFD {
            return Err(22);
        }
        let ready = point.expired(value, None);
        for w in self.watches.iter_mut().filter(|w| w.ofd == ofd) {
            if w.point == point && w.posted == 0 {
                if ready {
                    w.posted = POLLIN | POLLPRI;
                }
                return Ok(());
            }
            if ready && w.posted == (POLLIN | POLLPRI) {
                return Ok(());
            }
        }
        if self.watches.len() >= MAX_OFD {
            return Err(28);
        }
        self.watches.try_reserve(1).map_err(|_| 12)?;
        // Keep identical IDs adjacent, so pending thresholds share one sample.
        let pos = self.watches.partition_point(|w| w.point.id < point.id);
        self.watches.insert(
            pos,
            Watch {
                ofd,
                point,
                posted: if ready { POLLIN | POLLPRI } else { 0 },
            },
        );
        Ok(())
    }

    /// Sample a pending ID at most once per pass. Do not touch the bus
    /// while all events are posted or there are no subscriptions.
    pub fn sample(&mut self, now: u64, mut read: impl FnMut(u32) -> Result<u32>) {
        if self.watches.is_empty() || now < self.next_sample {
            return;
        }
        self.next_sample = now.saturating_add(1_000_000);
        let mut last = None;
        for w in self.watches.iter_mut().filter(|w| w.posted == 0) {
            let id = w.point.id;
            let value = match last {
                Some((prev, value)) if prev == id => value,
                _ => read(id),
            };
            last = Some((id, value));
            w.posted = match value {
                Ok(v) if w.point.expired(v, None) => POLLIN | POLLPRI,
                Ok(_) => 0,
                Err(_) => POLLERR,
            };
        }
    }

    pub fn ready(&self, ofd: usize) -> u16 {
        self.watches
            .iter()
            .filter(|w| w.ofd == ofd)
            .fold(0, |a, w| a | w.posted)
    }

    pub fn take(&mut self, ofd: usize) -> u16 {
        let mut mask = 0;
        self.watches.retain(|w| {
            if w.ofd != ofd || w.posted == 0 {
                return true;
            }
            mask |= w.posted;
            false
        });
        mask
    }

    // Pending waits belong to this particular counter lease. Do not let
    // an unrelated channel satisfy them after reallocation.
    pub(super) fn retire_counter(&mut self, id: u32) {
        for w in &mut self.watches {
            if w.point.id == id && w.posted == 0 {
                w.posted = POLLERR;
            }
        }
    }

    pub(super) fn release(&mut self, ofd: usize) {
        self.watches.retain(|w| w.ofd != ofd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delivered_once_per_ofd_coalescing_only_ready_arms() {
        let mut events = Notifications::default();
        let p = |threshold| Point { id: 5, threshold };
        for ofd in [4, 7] {
            for threshold in [1, 1, 2, 4] {
                events.arm(ofd, p(threshold), 0).unwrap();
            }
        }
        assert_eq!(events.watches.len(), 6);
        let mut reads = 0;
        events.sample(1, |id| {
            assert_eq!(id, 5);
            reads += 1;
            Ok(2)
        });
        assert_eq!(reads, 1);
        assert_eq!(events.ready(4), 3);
        assert_eq!(events.take(4), 3);
        assert_eq!(events.take(4), 0);
        events.release(7);
        assert_eq!(events.ready(7), 0);
        events.sample(1_000_000, |_| unreachable!());
        events.sample(1_000_001, |_| Ok(4));
        assert_eq!(events.take(4), 3);
        assert_eq!(events.take(7), 0);
        assert!(events.watches.is_empty());
    }

    #[test]
    fn completed_wrap_and_hardware_error_are_independent() {
        let mut events = Notifications::default();
        events
            .arm(
                9,
                Point {
                    id: 7,
                    threshold: u32::MAX,
                },
                0,
            )
            .unwrap();
        events
            .arm(
                9,
                Point {
                    id: 8,
                    threshold: 0,
                },
                u32::MAX,
            )
            .unwrap();
        assert_eq!(events.ready(9), 3);
        events.sample(1, |id| {
            assert_eq!(id, 8);
            Err(5)
        });
        assert_eq!(events.take(9), 3 | POLLERR);
        assert_eq!(events.take(9), 0);
    }
}
