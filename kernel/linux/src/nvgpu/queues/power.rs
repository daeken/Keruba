//! Fast deterministic mode without job tracking. R32 disallows submissions
//! to a channel which has given up its power reference. The hardware is
//! shared by both lanes of the same VM and by other clients.
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_ctrl.c#L1555-L1659
use super::{Driver, Ranges, Result, channel::Railgate, hardware_owner};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum State {
    Ordinary,
    Pinned,
    Idle,
}

impl Driver {
    /// Called during setup, before handing the caller its token. Roll
    /// back a staged ring and its buffer leases if hardware startup fails.
    pub fn prepare_queue(
        &mut self,
        ch: usize,
        power: impl FnOnce(usize, &Ranges, bool) -> Result<()>,
    ) -> Result<()> {
        let state = self.channel(ch)?.queue.as_ref().ok_or(22)?.power;
        if state == State::Idle
            && let Err(err) = self.queue_policy(ch, Railgate::Disallow, power)
        {
            self.channel(ch)?.queue = None;
            return Err(err);
        }
        Ok(())
    }

    pub fn queue_policy(
        &mut self,
        ch: usize,
        policy: Railgate,
        power: impl FnOnce(usize, &Ranges, bool) -> Result<()>,
    ) -> Result<()> {
        let c = self.channel(ch)?;
        let space = c.space.ok_or(22)?;
        let ring = c.queue.as_ref().ok_or(22)?;
        let next = match (ring.power, policy) {
            (State::Ordinary, _) => return Err(22),
            (State::Pinned, Railgate::Allow) => State::Idle,
            (State::Idle, Railgate::Disallow) => State::Pinned,
            _ => return Ok(()),
        };
        if next == State::Idle && ring.user.as_ref().is_some_and(|u| u.pending) {
            return Err(16);
        }
        if next == State::Pinned
            || !self.channels.iter().any(|other| {
                other.ofd != ch
                    && other.space == Some(space)
                    && other.queue.as_ref().is_some_and(|q| q.power != State::Idle)
            })
        {
            power(
                hardware_owner(space),
                self.space(space)?.ranges(),
                next == State::Pinned,
            )?;
        }
        self.channel(ch)?.queue.as_mut().ok_or(22)?.power = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nvgpu::{
        Nodes,
        address_space::{AddressSpace, XAVIER_REGIONS},
        channel::Queue,
    };
    use crate::vfs::ROOT;

    fn driver() -> Driver {
        let mut d = Driver::new(Nodes {
            gpu: ROOT,
            nvmap: ROOT,
            host: ROOT,
            cache: ROOT,
        });
        d.add_space(3, AddressSpace::new(&XAVIER_REGIONS).unwrap())
            .unwrap();
        for i in [7, 8] {
            d.open_channel(i, None).unwrap();
            let c = d.channel(i).unwrap();
            c.space = Some(3);
            c.group = Some(4);
        }
        d
    }
    fn request() -> Queue {
        Queue {
            entries: 32,
            inflight_jobs: 0,
            deterministic: true,
        }
    }
    #[test]
    fn only_idle_the_last_lane_and_restore_before_submission() {
        let mut d = driver();
        for i in [7, 8] {
            d.setup(i, request()).unwrap();
            d.prepare_queue(i, |owner, _, pin| {
                assert_eq!(owner, hardware_owner(3));
                assert!(pin);
                Ok(())
            })
            .unwrap();
            d.queue_policy(i, Railgate::Disallow, |_, _, _| unreachable!())
                .unwrap();
        }
        d.queue_policy(8, Railgate::Allow, |_, _, _| unreachable!())
            .unwrap();
        d.queue_policy(7, Railgate::Allow, |_, _, pin| {
            assert!(!pin);
            Ok(())
        })
        .unwrap();
        d.queue_policy(8, Railgate::Allow, |_, _, _| unreachable!())
            .unwrap();
        assert_eq!(
            d.queue_policy(7, Railgate::Disallow, |_, _, _| Err(5)),
            Err(5)
        );
        assert_eq!(
            d.channel(7).unwrap().queue.as_ref().unwrap().power,
            State::Idle
        );
        d.queue_policy(7, Railgate::Disallow, |_, _, pin| {
            assert!(pin);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            d.channel(7).unwrap().queue.as_ref().unwrap().power,
            State::Pinned
        );
    }
    #[test]
    fn failed_activation_releases_ring_and_ordinary_channels_have_no_option() {
        let mut d = driver();
        d.setup(7, request()).unwrap();
        assert_eq!(d.prepare_queue(7, |_, _, _| Err(16)), Err(16));
        assert!(d.channel(7).unwrap().queue.is_none());
        d.setup(
            7,
            Queue {
                deterministic: false,
                ..request()
            },
        )
        .unwrap();
        d.prepare_queue(7, |_, _, _| unreachable!()).unwrap();
        assert_eq!(
            d.queue_policy(7, Railgate::Allow, |_, _, _| unreachable!()),
            Err(22)
        );
    }
}
