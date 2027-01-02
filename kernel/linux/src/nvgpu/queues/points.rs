//! Host1x client-managed and submit syncpoints. A channel pins the VM until its
//! final close. The software maximum belongs to the lease and is distinct
//! from the hardware count advanced by ordinary GPU semaphore releases.
//!
//! NVIDIA R32 nvhost_syncpt_alloc / nvhost_reserve_syncpts
//! https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/drivers/video/tegra/host/nvhost_syncpt.c#L817-L842
//! https://github.com/OE4T/linux-tegra-4.9/blob/24bb9fd5cc76d7358a2082cf8b8ad9753c5bd98f/nvidia/drivers/video/tegra/host/nvhost_syncpt.c#L1026-L1046
use super::{Driver, Ranges, Result, hardware_owner};
use crate::nvgpu::address_space::XAVIER_SYNC_RO;

pub const COUNTERS: u32 = 704;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Syncpoint {
    pub id: u32,
    pub max: u32,
}

impl Syncpoint {
    /// A private alias outside the user and RO-syncpoint VA regions.
    pub const fn address(id: u32) -> u64 {
        XAVIER_SYNC_RO.base + XAVIER_SYNC_RO.bytes + id as u64 * XAVIER_SYNC_RO.sync_size as u64
    }
}

/// R32 keeps user_sync (GET_USER_SYNCPOINT) separate from the channel
/// sync used to signal mediated submissions. They cannot share a maximum.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Role {
    User,
    Submit,
}

pub(in crate::nvgpu) struct Counter {
    role: Role,
    ch: Option<usize>,
    space: usize,
    value: Syncpoint,
}

impl Driver {
    pub fn user_counter(
        &mut self,
        ch: usize,
        sample: impl FnOnce(u32) -> Result<u32>,
        install: impl FnOnce(usize, &Ranges) -> Result<()>,
    ) -> Result<Syncpoint> {
        self.counter(ch, Role::User, sample, install)
    }

    /// Reserve a private write alias and sample the starting count before
    /// the first doorbell. Nothing is issued until the caller stages and
    /// synchronously executes the entire job.
    pub fn submit_counter(
        &mut self,
        ch: usize,
        sample: impl FnOnce(u32) -> Result<u32>,
        install: impl FnOnce(usize, &Ranges) -> Result<()>,
    ) -> Result<Syncpoint> {
        self.counter(ch, Role::Submit, sample, install)
    }

    fn counter(
        &mut self,
        ch: usize,
        role: Role,
        sample: impl FnOnce(u32) -> Result<u32>,
        install: impl FnOnce(usize, &Ranges) -> Result<()>,
    ) -> Result<Syncpoint> {
        let c = self.channel(ch)?;
        let queue = c.queue.as_ref().ok_or(22)?;
        if role == Role::Submit {
            if queue.user.is_some() {
                return Err(22);
            }
            if queue.power != super::power::State::Ordinary {
                return Err(95);
            }
        }
        let space = c.space.ok_or(22)?;
        if let Some(lease) = self
            .counters
            .iter()
            .find(|p| p.ch == Some(ch) && p.role == role)
        {
            if role == Role::Submit && sample(lease.value.id)? != lease.value.max {
                // A previously failed batch may have reached host1x. Do
                // not reuse a stale maximum or replay the submission.
                return Err(5);
            }
            return Ok(lease.value);
        }
        // Zero is the graphics host. AVP0 and the two display vblanks
        // are reserved. No other Keruba host1x clients allocate IDs.
        // A zero hardware sample is never an allocation criterion.
        let id = (1..COUNTERS)
            .find(|id| {
                !matches!(*id, 10 | 26 | 27) && !self.counters.iter().any(|p| p.value.id == *id)
            })
            .ok_or(28)?;
        self.counters.try_reserve(1).map_err(|_| 12)?;
        let value = Syncpoint {
            id,
            max: sample(id)?,
        };
        self.space(space)?
            .map_counter(id, |ranges| install(hardware_owner(space), ranges))?;
        self.counters.push(Counter {
            role,
            ch: Some(ch),
            space,
            value,
        });
        Ok(value)
    }

    /// Commit exactly one observed hardware increment to this live lease.
    pub fn finish_submit(&mut self, ch: usize, before: Syncpoint, live: u32) -> Result<Syncpoint> {
        let lease = self
            .counters
            .iter_mut()
            .find(|p| p.role == Role::Submit && p.ch == Some(ch))
            .ok_or(22)?;
        if before != lease.value {
            return Err(5);
        }
        lease.value.max =
            crate::nvgpu::syncpoint_math::advance_submit(before.max, live).ok_or(5)?;
        Ok(lease.value)
    }

    /// Test waits before publishing any new GPFIFO entry. A counter
    /// leased through GET_USER_SYNCPOINT has a client-managed timeline.
    pub fn submit_ready(
        &self,
        point: crate::nvgpu::host::Point,
        sample: impl FnOnce(u32) -> Result<u32>,
    ) -> Result<bool> {
        if point.id == 0 || point.id >= COUNTERS {
            return Err(22);
        }
        Ok(point.expired(sample(point.id)?, self.issued_max(point.id)))
    }

    pub fn issued_max(&self, id: u32) -> Option<u32> {
        self.counters
            .iter()
            .find(|p| p.value.id == id && p.ch.is_some() && p.role == Role::Submit)
            .map(|p| p.value.max)
    }

    pub fn read_max(&self, id: u32) -> Result<u32> {
        if id >= COUNTERS {
            return Err(22);
        }
        self.counters
            .iter()
            .find(|p| p.value.id == id && p.ch.is_some())
            .map(|p| p.value.max)
            .ok_or(95)
    }

    pub(in crate::nvgpu) fn close_counter(&mut self, ch: usize) {
        while let Some(p) = self.counters.iter_mut().find(|p| p.ch == Some(ch)) {
            let (space, id) = (p.space, p.value.id);
            p.ch = None;
            self.notifications.retire_counter(id);
            if let Ok(vm) = self.space(space) {
                vm.drop_counter(id);
            }
        }
    }

    /// Whole-VM retirements run first. A surviving VM must invalidate
    /// both roots before a retired ID becomes eligible for reuse.
    pub fn reap_counters(&mut self, mut install: impl FnMut(usize, &Ranges) -> Result<()>) {
        let mut i = 0;
        while i < self.counters.len() {
            let p = &self.counters[i];
            if p.ch.is_none() {
                let space = p.space;
                let result = match self.space(space) {
                    Ok(vm) => install(hardware_owner(space), vm.ranges()),
                    Err(_) => Ok(()),
                };
                if result.is_ok() {
                    self.counters.swap_remove(i);
                    continue;
                }
            }
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nvgpu::{
        Nodes,
        address_space::{AddressSpace, XAVIER_REGIONS},
        channel::Queue,
        host::Point,
    };
    use crate::{fd::POLLERR, vfs::ROOT};

    fn channel(d: &mut Driver, ch: usize, space: usize) {
        d.open_channel(ch, None).unwrap();
        let c = d.channel(ch).unwrap();
        c.group = Some(4);
        c.space = Some(space);
        d.setup(
            ch,
            Queue {
                entries: 8,
                inflight_jobs: 0,
                deterministic: false,
            },
        )
        .unwrap();
    }
    fn driver() -> Driver {
        let mut d = Driver::new(Nodes {
            gpu: ROOT,
            nvmap: ROOT,
            host: ROOT,
            cache: ROOT,
        });
        for i in [2, 3] {
            d.add_space(i, AddressSpace::new(&XAVIER_REGIONS).unwrap())
                .unwrap();
        }
        channel(&mut d, 7, 2);
        channel(&mut d, 8, 2);
        channel(&mut d, 9, 3);
        d
    }

    #[test]
    fn only_the_owning_vm_gets_a_counter_and_plans_keep_it() {
        let mut d = driver();
        assert_eq!(d.user_counter(7, |_| Ok(123), |_, _| Err(28)), Err(28));
        assert!(d.space(2).unwrap().ranges().syncpoints().is_empty());
        let first = d
            .user_counter(
                7,
                |id| {
                    assert_eq!(id, 1);
                    Ok(65_536)
                },
                |owner, vm| {
                    assert_eq!(owner, hardware_owner(2));
                    assert_eq!(vm.syncpoints(), [1]);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(d.read_max(1), Ok(65_536));
        assert_eq!(d.read_max(0), Err(95));
        assert_eq!(d.read_max(COUNTERS), Err(22));
        assert_eq!(
            d.user_counter(7, |_| unreachable!(), |_, _| unreachable!()),
            Ok(first)
        );
        let second = d.user_counter(8, |_| Ok(0), |_, _| Ok(())).unwrap();
        assert_ne!(first.id, second.id);
        let snapshot = d
            .space(2)
            .unwrap()
            .ranges()
            .plan(&[], |_| unreachable!())
            .unwrap();
        assert_eq!(snapshot.syncpoints(), [1, 2]);
        assert!(d.space(3).unwrap().ranges().syncpoints().is_empty());
        assert!(Syncpoint::address(1) >= XAVIER_SYNC_RO.base + XAVIER_SYNC_RO.bytes);
        assert_eq!(Syncpoint::address(2) - Syncpoint::address(1), 4096);
    }

    #[test]
    fn separate_submit_maximum_advances_only_on_a_live_hardware_increment() {
        let mut d = driver();
        let user = d.user_counter(7, |_| Ok(99), |_, _| Ok(())).unwrap();
        let mut prior = d
            .submit_counter(7, |_| Ok(u32::MAX), |_, _| Ok(()))
            .unwrap();
        assert_ne!(prior.id, user.id);
        for id in [0, COUNTERS, u32::MAX] {
            assert_eq!(
                d.submit_ready(Point { id, threshold: 1 }, |_| unreachable!()),
                Err(22)
            );
        }
        let pending = Point {
            id: user.id,
            threshold: 100,
        };
        assert_eq!(d.submit_ready(pending, |_| Ok(99)), Ok(false));
        assert_eq!(d.submit_ready(pending, |_| Ok(100)), Ok(true));
        let signed_wrap = Point {
            id: user.id,
            threshold: 0,
        };
        assert_eq!(d.submit_ready(signed_wrap, |_| Ok(u32::MAX)), Ok(false));
        assert_eq!(d.submit_ready(signed_wrap, |_| Ok(0)), Ok(true));
        assert_eq!(d.issued_max(user.id), None);
        assert_eq!(d.issued_max(prior.id), Some(u32::MAX));
        assert_eq!(d.finish_submit(8, prior, 0), Err(22));
        assert_eq!(d.finish_submit(7, user, 100), Err(5));
        for live in [u32::MAX, 1, 9] {
            assert_eq!(d.finish_submit(7, prior, live), Err(5));
            assert_eq!(d.read_max(prior.id), Ok(u32::MAX));
        }
        for new in [0, 1, 2] {
            let now = d.finish_submit(7, prior, new).unwrap();
            assert_eq!(d.finish_submit(7, prior, new), Err(5));
            assert_eq!(d.issued_max(prior.id), Some(new));
            assert_eq!(d.read_max(user.id), Ok(99));
            assert_eq!(
                d.submit_counter(7, |_| Ok(new), |_, _| unreachable!()),
                Ok(now)
            );
            prior = now;
        }
        assert_eq!(
            d.submit_counter(7, |_| Ok(4), |_, _| unreachable!()),
            Err(5)
        );
        d.release(7);
        assert_eq!(d.issued_max(prior.id), None);
        assert_eq!(d.read_max(user.id), Err(95));
        assert!(d.space(2).unwrap().ranges().syncpoints().is_empty());
        d.reap_counters(|_, _| Err(5));
        assert_eq!(d.counters.len(), 2);
        d.reap_counters(|_, _| Ok(()));
        assert!(d.counters.is_empty());
    }

    #[test]
    fn counter_id_stays_pinned_through_failed_invalidation() {
        let mut d = driver();
        let lease = |d: &mut Driver, ch| d.user_counter(ch, |_| Ok(1), |_, _| Ok(())).unwrap().id;
        assert_eq!(lease(&mut d, 7), 1);
        d.notifications
            .arm(
                22,
                Point {
                    id: 1,
                    threshold: 2,
                },
                1,
            )
            .unwrap();
        d.release(7);
        assert_eq!(d.notifications.take(22), POLLERR);
        assert_eq!(d.read_max(1), Err(95));
        d.reap_counters(|owner, vm| {
            assert_eq!(owner, hardware_owner(2));
            assert!(vm.syncpoints().is_empty());
            Err(5)
        });
        assert_eq!(lease(&mut d, 8), 2);
        d.reap_counters(|_, vm| {
            assert_eq!(vm.syncpoints(), [2]);
            Ok(())
        });
        assert_eq!(lease(&mut d, 9), 1);
        assert_eq!(d.space(3).unwrap().ranges().syncpoints(), [1]);
        d.release(9);
        d.release(3);
        assert_eq!(d.take_retirement(), Some(hardware_owner(3)));
        d.reap_counters(|_, _| unreachable!());
        channel(&mut d, 7, 2);
        assert_eq!(lease(&mut d, 7), 1);
    }
}
