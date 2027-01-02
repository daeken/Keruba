//! R32 queues with kernel-managed physical submissions. Descriptors are resolved when an ioctl is
//! issued. A channel pins its parent open descriptions, independently of
//! descriptor numbers or tables. The GPU sees only checked kernel entries.

use super::alloc::{rc::Rc, vec::Vec};
mod context;
pub use context::{ContextBank, GraphicsGroup, Transfer};
mod points;
mod power;
pub(super) use points::Counter;
pub use points::{COUNTERS, Syncpoint};
mod user;
use super::{Anonymous, Driver, channel, hardware_owner};
use crate::{
    fd::{Files, prime::Buffer},
    nouveau::{PUSHES, Ranges, submit::Push, syncobj::UserMemory},
    vfs::Result,
};
pub use user::{NOTIFY, UserIo};

/// Six logical queues share one address space. Two owners can coexist,
/// with bounded, serialized batches on GR or the dedicated CE2 runlist.
pub const LANES: u32 = 6;
pub const OWNERS: usize = 2;
const _: () = assert!(LANES <= u8::BITS && LANES.is_multiple_of(2));

/// Pairs zero and one are the two original Nouveau owners. Extra
/// pairs extend each owner's queues without taking the other slot.
pub fn lane_slot(owner: usize, lane: u32) -> Result<(usize, usize)> {
    if owner >= OWNERS || !(1..=LANES).contains(&lane) {
        return Err(22);
    }
    let index = (lane - 1) as usize;
    Ok((owner + index / 2 * OWNERS, index % 2))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Runlist {
    Graphics,
    Copy,
}

/// Requested microseconds are retained separately from the rounded 8-bit
/// timeout and four-bit shift published to GV11B on the next submission.
pub const DEFAULT_SLICE_US: u32 = 128 << 3;

/// Applied to each lane in the TSG before its next synchronous doorbell.
/// R32's API uses bit flags. The FECS context uses a separate encoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Schedule {
    pub slice_us: u32,
    compute: Compute,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Compute {
    Wfi,
    Cta,
    Cilp,
}

impl Schedule {
    pub const INITIAL: Self = Self {
        slice_us: DEFAULT_SLICE_US,
        compute: Compute::Wfi,
    };

    pub fn fecs_compute(self) -> u32 {
        match self.compute {
            Compute::Wfi => 0,
            Compute::Cta => 1,
            Compute::Cilp => 2,
        }
    }
}

pub(super) struct Group {
    identity: Rc<()>,
    pub(super) context_space: Option<usize>,
    pub(super) ofd: usize,
    runlist: Runlist,
    schedule: Schedule,
}

pub(super) struct Channel {
    runlist: Runlist,
    pub(super) ofd: usize,
    pub(super) space: Option<usize>,
    pub(super) group: Option<usize>,
    queue: Option<Ring>,
    control: Option<Rc<usize>>,
    record: Option<(Buffer, u64)>,
    watchdog: Watchdog,
}

// The R32 per-channel inactivity watchdog belongs to the channel OFD,
// even across ring setup and TSG changes. It is distinct from the
// dispatcher's hard upper bound on any synchronous GPU transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Watchdog {
    pub enabled: bool,
    pub limit_ms: u32,
    pub disable_dump: bool,
}

impl Watchdog {
    const INITIAL: Self = Self {
        enabled: true,
        limit_ms: 5000,
        disable_dump: false,
    };
}

struct Ring {
    lane: u32,
    class: Option<u16>,
    entries: u32,
    pushes: Vec<Push>,
    user: Option<user::Producer>,
    power: power::State,
}

pub struct Job<'a> {
    pub graphics_group: Option<GraphicsGroup>,
    pub owner: usize,
    pub lane: u32,
    pub runlist: Runlist,
    pub schedule: Schedule,
    pub watchdog: Watchdog,
    pub ranges: &'a Ranges,
    pub pushes: &'a [Push],
}

impl Group {
    fn graphics_group(&self) -> Option<GraphicsGroup> {
        (self.runlist == Runlist::Graphics).then(|| GraphicsGroup::from_group(&self.identity))
    }
}

impl Driver {
    fn channel(&mut self, ofd: usize) -> Result<&mut Channel> {
        self.channels.iter_mut().find(|ch| ch.ofd == ofd).ok_or(9)
    }

    pub fn open_channel(&mut self, ofd: usize, runlist: Option<u32>) -> Result<()> {
        let runlist = match runlist {
            None | Some(0) => Runlist::Graphics,
            Some(1) => Runlist::Copy,
            _ => return Err(95),
        };
        if ofd >= super::MAX_OFD || self.channels.iter().any(|c| c.ofd == ofd) {
            return Err(22);
        }
        self.channels.try_reserve(1).map_err(|_| 12)?;
        self.channels.push(Channel {
            runlist,
            ofd,
            space: None,
            group: None,
            queue: None,
            control: None,
            record: None,
            watchdog: Watchdog::INITIAL,
        });
        Ok(())
    }

    /// R32 os/linux/ioctl_channel.c:gk20a_channel_set_wdt_status.
    /// Omitting SET_TIMEOUT preserves the last limit, including while off.
    pub fn set_watchdog(
        &mut self,
        ch: usize,
        enabled: bool,
        timeout_ms: Option<u32>,
        disable_dump: bool,
    ) -> Result<()> {
        let w = &mut self.channel(ch)?.watchdog;
        w.enabled = enabled;
        w.disable_dump = disable_dump;
        if let Some(ms) = timeout_ms {
            w.limit_ms = ms;
        }
        Ok(())
    }

    // All channels in a TSG share the same GPU address space. Accept
    // both bind orders. Holding both references until close also prevents
    // another process reusing the numeric OFD key while it is in use.
    fn compatible(&self, space: Option<usize>, group: Option<usize>) -> Result<()> {
        if let (Some(space), Some(group)) = (space, group) {
            let held = self
                .groups
                .iter()
                .find(|g| g.ofd == group)
                .and_then(|g| g.context_space);
            if held.is_some_and(|s| s != space)
                || self
                    .channels
                    .iter()
                    .any(|c| c.group == Some(group) && c.space.is_some_and(|s| s != space))
            {
                return Err(22);
            }
        }
        Ok(())
    }

    pub fn bind_space(&mut self, files: &mut Files, ch: usize, space: usize) -> Result<()> {
        self.space(space)?;
        let c = self.channel(ch)?;
        if c.space.is_some() {
            return Err(22);
        }
        let group = c.group;
        self.compatible(Some(space), group)?;
        files.pin_gpu_parent(space, Anonymous::AddressSpace)?;
        self.channel(ch)?.space = Some(space);
        Ok(())
    }

    pub fn bind_group(&mut self, files: &mut Files, ch: usize, group: usize) -> Result<()> {
        let c = self.channel(ch)?;
        if c.group.is_some() {
            return Err(22);
        }
        let space = c.space;
        let runlist = c.runlist;
        // R32 common/fifo/tsg.c fixes the runlist for the lifetime of
        // the TSG, including intervals with no bound channels.
        let new = match self.groups.iter().find(|g| g.ofd == group) {
            Some(g) if g.runlist != runlist => return Err(22),
            Some(_) => false,
            None => true,
        };
        self.compatible(space, Some(group))?;
        if new {
            self.groups.try_reserve(1).map_err(|_| 12)?;
        }
        files.pin_gpu_parent(group, Anonymous::Tsg)?;
        if new {
            self.groups.push(Group {
                identity: Rc::new(()),
                context_space: None,
                ofd: group,
                runlist,
                schedule: Schedule::INITIAL,
            });
        }
        self.channel(ch)?.group = Some(group);
        Ok(())
    }

    fn schedule(&self, group: usize) -> Schedule {
        self.groups
            .iter()
            .find(|g| g.ofd == group)
            .map_or(Schedule::INITIAL, |g| g.schedule)
    }

    pub fn timeslice(&self, group: usize) -> u32 {
        self.schedule(group).slice_us
    }

    // No batch is outstanding between dispatches. The renderer updates
    // the quiescent runlist before the next doorbell on each affected lane.
    pub fn set_timeslice(&mut self, group: usize, us: u32) -> Result<()> {
        if !(1000..=50_000).contains(&us) {
            return Err(22);
        }
        self.groups
            .iter_mut()
            .find(|g| g.ofd == group)
            .ok_or(22)?
            .schedule
            .slice_us = us;
        Ok(())
    }

    // R32 shares the compute setting across the entire TSG. Reapplying a
    // mode succeeds. A downgrade requires a new context.
    // https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gp10b/gr_gp10b.c#L2254-L2338
    // https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L1560-L1681
    pub fn set_preemption(
        &mut self,
        ch: usize,
        graphics: channel::GraphicsPreemption,
        compute: channel::ComputePreemption,
    ) -> Result<()> {
        use channel::{ComputePreemption as C, GraphicsPreemption as G};
        let channel = self.channel(ch)?;
        let group = channel.group.ok_or(22)?;
        let class = channel.queue.as_ref().and_then(|q| q.class).ok_or(22)?;
        let tsg = self.groups.iter_mut().find(|g| g.ofd == group).ok_or(22)?;
        if graphics == G::Pixel {
            return Err(if compute == C::Cilp { 22 } else { 95 });
        }
        let target = match compute {
            C::Unchanged => return Ok(()),
            C::Wfi => Compute::Wfi,
            C::Cta => Compute::Cta,
            C::Cilp => Compute::Cilp,
        };
        if target < tsg.schedule.compute {
            return Err(22);
        }
        if target != tsg.schedule.compute {
            if tsg.runlist != Runlist::Graphics || !matches!(class, 0xc3c0 | 0xc397) {
                return Err(95);
            }
            tsg.schedule.compute = target;
        }
        Ok(())
    }

    pub fn unbind_group(&mut self, files: &mut Files, ch: usize, group: usize) -> Result<()> {
        let c = self.channel(ch)?;
        if c.group != Some(group) {
            return Err(22);
        }
        files.unpin_held_gpu_parent(group, Anonymous::Tsg)?;
        c.group = None;
        self.retire_ring(ch);
        self.reap = true;
        Ok(())
    }

    // A successful synchronous submit has no pending hardware fetch, but
    // RAMIN, FECS, the BAR2 method buffer and queue cursors can still be
    // live. Mark the logical lane unavailable until the dispatcher has
    // quiesced and reset it. A final AS close retires the whole owner.
    pub(super) fn retire_ring(&mut self, ch: usize) {
        let Ok(c) = self.channel(ch) else { return };
        if let (Some(space), Some(ring)) = (c.space, c.queue.take()) {
            let vm = self.space(space).expect("live ring pins its VM");
            vm.retired_lanes |= 1 << (ring.lane - 1);
        }
    }

    /// Drain while serialized against channel setup, before releasing
    /// removed mappings. A hardware error makes that entire owner lost.
    pub fn reap_lanes(&mut self, mut clear: impl FnMut(usize, u32, &Ranges)) {
        for (space, vm) in &mut self.spaces {
            let mut retired = core::mem::take(&mut vm.retired_lanes);
            while retired != 0 {
                let lane = retired.trailing_zeros() + 1;
                retired &= retired - 1;
                clear(hardware_owner(*space), lane, vm.ranges());
            }
        }
    }

    pub fn setup(&mut self, ch: usize, request: channel::Queue) -> Result<()> {
        let c = self.channel(ch)?;
        let space = c.space.ok_or(22)?;
        if c.group.is_none() || c.queue.is_some() {
            return Err(22);
        }
        // Only the preallocated path without job tracking is available.
        if request.inflight_jobs != 0 {
            return Err(95);
        }
        if !(2..=65536).contains(&request.entries) || !request.entries.is_power_of_two() {
            return Err(22);
        }
        let retired = self.space(space)?.retired_lanes;
        let lane = (1..=LANES)
            .find(|&lane| {
                retired & (1 << (lane - 1)) == 0
                    && !self.channels.iter().any(|other| {
                        other.space == Some(space)
                            && other.queue.as_ref().is_some_and(|q| q.lane == lane)
                    })
            })
            .ok_or(28)?;
        // A synchronous submission stages at most one hardware batch.
        let mut pushes = Vec::new();
        pushes
            .try_reserve_exact((request.entries - 1).min(PUSHES) as usize)
            .map_err(|_| 12)?;
        self.channel(ch)?.queue = Some(Ring {
            lane,
            class: None,
            entries: request.entries,
            pushes,
            user: None,
            power: if request.deterministic {
                power::State::Idle
            } else {
                power::State::Ordinary
            },
        });
        Ok(())
    }

    /// Runlist 0 includes GR and two logical copy engines. The dedicated
    /// copy runlist 1 has no GR context and accepts only the copy class.
    pub fn allocate_context(
        &mut self,
        files: &mut Files,
        ch: usize,
        class: u16,
        cilp: bool,
        activate: impl FnOnce(usize, u32, &Ranges) -> Result<()>,
    ) -> Result<()> {
        if !matches!(class, 0xc3c0 | 0xc397 | 0x902d | 0xa140 | 0xc3b5) {
            return Err(22);
        }
        let c = self.channel(ch)?;
        if c.runlist == Runlist::Copy && class != 0xc3b5 {
            return Err(22);
        }
        let lane = c.queue.as_ref().ok_or(22)?.lane;
        let space = c.space.ok_or(22)?;
        if cilp && !matches!(class, 0xc3c0 | 0xc397) {
            return Err(22);
        }
        let gr = c.runlist == Runlist::Graphics;
        let group = c.group.ok_or(22)?;
        let index = self.groups.iter().position(|g| g.ofd == group).ok_or(22)?;
        let held = self.groups[index].context_space;
        if held.is_some_and(|s| s != space) {
            return Err(22);
        }

        // R32 gk20a_alloc_obj_ctx takes one VM reference for the first GR
        // context and drops it on allocation failure. The channel already
        // holds the AS even if userspace has closed its last AS descriptor.
        let ranges = self.space(space)?.ranges();
        let first = gr && held.is_none();
        if first {
            files.pin_gpu_parent(space, Anonymous::AddressSpace)?;
        }
        if let Err(err) = activate(hardware_owner(space), lane, ranges) {
            if first {
                files.unpin_held_gpu_parent(space, Anonymous::AddressSpace)?;
            }
            return Err(err);
        }
        if first {
            self.groups[index].context_space = Some(space);
        }
        if cilp {
            self.groups[index].schedule.compute = Compute::Cilp;
        }
        self.channel(ch)?.queue.as_mut().ok_or(22)?.class = Some(class);
        Ok(())
    }

    pub fn set_notifier(
        &mut self,
        ch: usize,
        buffer: Buffer,
        request: channel::Notifier,
        initialize: impl FnOnce(usize, u64, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let c = self.channel(ch)?;
        if !buffer.linear() || !buffer.layout.coherent {
            return Err(22);
        }
        request.validate(buffer.layout.size)?;
        initialize(
            *buffer.pages,
            request.offset,
            &[0; channel::NOTIFICATION_BYTES as usize],
        )?;
        c.record = Some((buffer, request.offset));
        Ok(())
    }

    /// Stage a single batch. The executor preserves the wait-for-fetch bit
    /// and appends its own hardware completion record. Delayed failures
    /// cannot leave a prefix of unchecked GPFIFO entries on a live channel.
    pub fn stage(
        &mut self,
        ch: usize,
        submission: channel::Submission,
        user: &mut impl UserMemory,
    ) -> Result<Job<'_>> {
        let c = self.channels.iter_mut().find(|c| c.ofd == ch).ok_or(9)?;
        let space = c.space.ok_or(22)?;
        let queue = c.queue.as_mut().ok_or(22)?;
        if queue.user.is_some() {
            return Err(22);
        }
        if queue.power == power::State::Idle {
            return Err(22);
        }
        if queue.power == power::State::Pinned
            && (submission.wait.is_some() || submission.signal.is_some())
        {
            return Err(95);
        }
        let count = submission.count();
        if count >= queue.entries || count > PUSHES {
            return Err(7);
        }
        let ranges = self
            .spaces
            .iter()
            .find(|(ofd, _)| *ofd == space)
            .ok_or(9)?
            .1
            .ranges();
        queue.pushes.clear();
        for i in 0..count {
            let p = submission.push(i, user)?;
            ranges.walk(p.va, p.bytes.into(), |span| {
                if span.kind == 0 { Ok(()) } else { Err(22) }
            })?;
            queue.pushes.push(Push {
                va: p.va,
                bytes: p.bytes,
                no_prefetch: p.wait,
            });
        }
        let group = self
            .groups
            .iter()
            .find(|g| Some(g.ofd) == c.group)
            .ok_or(22)?;
        Ok(Job {
            graphics_group: group.graphics_group(),
            owner: hardware_owner(space),
            lane: queue.lane,
            runlist: c.runlist,
            schedule: group.schedule,
            watchdog: c.watchdog,
            ranges,
            pushes: &queue.pushes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        Nodes,
        address_space::{AddressSpace, XAVIER_REGIONS},
    };
    use super::*;
    use crate::{
        fd::{Fds, FileLimit},
        vfs::{ROOT, Vfs},
    };

    fn driver() -> Driver {
        Driver::new(Nodes {
            gpu: ROOT,
            host: ROOT,
            nvmap: ROOT,
            cache: ROOT,
        })
    }

    fn space() -> AddressSpace {
        AddressSpace::new(&XAVIER_REGIONS).unwrap()
    }

    fn request() -> channel::Queue {
        channel::Queue {
            entries: 64,
            inflight_jobs: 0,
            deterministic: false,
        }
    }

    #[test]
    fn watch_is_per_channel_and_remembers_explicit_timeout_across_disable() {
        let mut d = driver();
        assert_eq!(d.set_watchdog(7, true, None, true), Err(9));
        d.open_channel(7, None).unwrap();
        d.open_channel(8, None).unwrap();
        d.set_watchdog(7, true, Some(500), true).unwrap();
        d.set_watchdog(7, false, None, false).unwrap();
        assert_eq!(
            d.channel(7).unwrap().watchdog,
            Watchdog {
                enabled: false,
                limit_ms: 500,
                disable_dump: false
            }
        );
        d.set_watchdog(7, true, None, true).unwrap();
        assert_eq!(
            d.channel(7).unwrap().watchdog,
            Watchdog {
                enabled: true,
                limit_ms: 500,
                disable_dump: true
            }
        );
        assert_eq!(d.channel(8).unwrap().watchdog, Watchdog::INITIAL);
    }

    #[test]
    fn physical_roots_are_disjoint_and_first_pair_order_is_stable() {
        let mut seen = 0u32;
        for owner in 0..OWNERS {
            for lane in 1..=LANES {
                let (pair, index) = lane_slot(owner, lane).unwrap();
                if lane <= 2 {
                    assert_eq!((pair, index), (owner, lane as usize - 1));
                }
                let bit = 1 << (2 * pair + index);
                assert_eq!(seen & bit, 0);
                seen |= bit;
            }
        }
        assert_eq!(seen, (1 << (OWNERS as u32 * LANES)) - 1);
        assert_eq!(lane_slot(0, 0), Err(22));
        assert_eq!(lane_slot(0, LANES + 1), Err(22));
        assert_eq!(lane_slot(OWNERS, 1), Err(22));
    }

    #[test]
    fn distinct_lanes_across_groups_reuse_only_after_retirement() {
        let mut arena = [0; 12288];
        let mut fs = Vfs::new(&mut arena);
        let mut f = Files::new();
        let mut t = Fds::new();
        let mut d = driver();
        let mut open = |kind| f.nvgpu_anonymous(&mut t, FileLimit::INITIAL, kind).unwrap();
        let spaces = [open(Anonymous::AddressSpace), open(Anonymous::AddressSpace)];
        let groups = [
            open(Anonymous::Tsg),
            open(Anonymous::Tsg),
            open(Anonymous::Tsg),
        ];
        let channels: [_; 8] = core::array::from_fn(|_| open(Anonymous::Channel));
        for (_, a) in spaces {
            d.add_space(a, space()).unwrap();
        }
        for (i, &(_, ch)) in channels.iter().enumerate() {
            let a = spaces[usize::from(i == 7)].1;
            let g = groups[if i < 4 {
                0
            } else if i < 7 {
                1
            } else {
                2
            }]
            .1;
            d.open_channel(ch, None).unwrap();
            d.bind_space(&mut f, ch, a).unwrap();
            d.bind_group(&mut f, ch, g).unwrap();
            if i != 6 {
                d.setup(ch, request()).unwrap();
                d.allocate_context(&mut f, ch, 0xc3c0, false, |owner, lane, _| {
                    assert_eq!(owner, hardware_owner(a));
                    assert_eq!(lane, if i == 7 { 1 } else { i as u32 + 1 });
                    Ok(())
                })
                .unwrap();
            }
        }
        assert_eq!(d.setup(channels[6].1, request()), Err(28));
        f.nvgpu = Some(d);
        f.close(&mut t, channels[2].0, &mut fs, |_| unreachable!())
            .unwrap();
        let mut d = f.nvgpu.take().unwrap();
        assert_eq!(d.setup(channels[6].1, request()), Err(28));
        let mut cleared = None;
        d.reap_lanes(|owner, lane, _| assert_eq!(cleared.replace((owner, lane)), None));
        assert_eq!(cleared, Some((hardware_owner(spaces[0].1), 3)));
        d.reap_lanes(|_, _, _| unreachable!());
        d.setup(channels[6].1, request()).unwrap();
        assert_eq!(
            d.channel(channels[6].1)
                .unwrap()
                .queue
                .as_ref()
                .unwrap()
                .lane,
            3
        );
        f.nvgpu = Some(d);
        for (fd, _) in spaces
            .into_iter()
            .chain(groups)
            .chain(channels)
            .filter(|&(fd, _)| fd != channels[2].0)
        {
            f.close(&mut t, fd, &mut fs, |_| unreachable!()).unwrap();
        }
        f.assert_drained();
        fs.assert_drained();
    }

    #[test]
    fn queue_pins_both_parents_after_descriptor_reuse_and_retires_once() {
        let mut arena = [0; 12288];
        let mut fs = Vfs::new(&mut arena);
        let mut f = Files::new();
        let mut t = Fds::new();
        let mut d = driver();
        let mut open = |kind| f.nvgpu_anonymous(&mut t, FileLimit::INITIAL, kind).unwrap();
        let (asfd, a) = open(Anonymous::AddressSpace);
        let (tsgfd, g) = open(Anonymous::Tsg);
        let (fd, ch) = open(Anonymous::Channel);
        d.add_space(a, space()).unwrap();
        d.open_channel(ch, None).unwrap();
        assert_eq!(f.nvgpu_channel(&t, fd), Ok(ch));
        assert_eq!(f.nvgpu_channel(&t, asfd), Err(22));
        assert_eq!(d.setup(ch, request()), Err(22));
        d.bind_space(&mut f, ch, a).unwrap();
        assert_eq!(d.bind_group(&mut f, ch, a), Err(22));
        d.bind_group(&mut f, ch, g).unwrap();
        assert_eq!(d.bind_group(&mut f, ch, g), Err(22));
        d.setup(ch, request()).unwrap();
        assert_eq!(d.setup(ch, request()), Err(22));
        f.nvgpu = Some(d);
        for x in [asfd, tsgfd] {
            f.close(&mut t, x, &mut fs, |_| unreachable!()).unwrap();
        }
        let (reused, ofd) = f
            .nvgpu_anonymous(&mut t, FileLimit::INITIAL, Anonymous::Tsg)
            .unwrap();
        assert_eq!(reused, asfd);
        assert!(ofd != a && ofd != g);
        let mut d = f.nvgpu.take().unwrap();
        assert!(d.space(a).is_ok());
        assert_eq!(d.take_retirement(), None);
        d.allocate_context(&mut f, ch, 0xc3c0, false, |owner, lane, _| {
            assert_eq!(lane, 1);
            assert_eq!(owner, hardware_owner(a));
            Err(5)
        })
        .unwrap_err();
        assert_eq!(d.groups[0].context_space, None);
        f.nvgpu = Some(d);
        f.close(&mut t, fd, &mut fs, |_| unreachable!()).unwrap();
        let d = f.nvgpu.as_mut().unwrap();
        assert_eq!(d.take_retirement(), Some(hardware_owner(a)));
        assert_eq!(d.take_retirement(), None);
        f.close(&mut t, reused, &mut fs, |_| unreachable!())
            .unwrap();
        f.assert_drained();
        fs.assert_drained();
    }

    #[test]
    fn scheduling_follows_group_lifetime_and_requires_a_live_object_for_wfi() {
        use channel::{ComputePreemption as C, GraphicsPreemption as G};
        let mut arena = [0; 12288];
        let mut fs = Vfs::new(&mut arena);
        let mut f = Files::new();
        let mut t = Fds::new();
        let mut d = driver();
        let mut open = |kind| f.nvgpu_anonymous(&mut t, FileLimit::INITIAL, kind).unwrap();
        let (afd, a) = open(Anonymous::AddressSpace);
        let (gfd, g) = open(Anonymous::Tsg);
        let (ofd, other) = open(Anonymous::Tsg);
        let (cfd, ch) = open(Anonymous::Channel);
        let (dfd, copy) = open(Anonymous::Channel);
        d.add_space(a, space()).unwrap();
        d.open_channel(ch, None).unwrap();
        d.open_channel(copy, Some(1)).unwrap();
        d.bind_space(&mut f, ch, a).unwrap();
        d.bind_group(&mut f, ch, g).unwrap();
        d.setup(ch, request()).unwrap();
        assert_eq!(d.timeslice(g), 1024);
        assert_eq!(d.set_preemption(ch, G::Unchanged, C::Wfi), Err(22));
        assert_eq!(
            d.allocate_context(&mut f, ch, 0xc3c0, true, |_, _, _| Err(12)),
            Err(12)
        );
        assert_eq!(d.schedule(g), Schedule::INITIAL);
        assert_eq!(d.set_preemption(ch, G::Wfi, C::Unchanged), Err(22));
        d.allocate_context(&mut f, ch, 0xc3c0, false, |_, _, _| Ok(()))
            .unwrap();
        assert_eq!(d.set_preemption(ch, G::Wfi, C::Wfi), Ok(()));
        assert_eq!(d.set_preemption(ch, G::Unchanged, C::Wfi), Ok(()));
        assert_eq!(d.set_preemption(ch, G::Pixel, C::Cilp), Err(22));
        assert_eq!(d.schedule(g).fecs_compute(), 0);
        for (mode, word) in [(C::Cta, 1), (C::Cilp, 2)] {
            d.set_preemption(ch, G::Wfi, mode).unwrap();
            d.set_preemption(ch, G::Unchanged, mode).unwrap();
            d.set_preemption(ch, G::Unchanged, C::Unchanged).unwrap();
            assert_eq!(d.set_preemption(ch, G::Unchanged, C::Wfi), Err(22));
            assert_eq!(d.schedule(g).fecs_compute(), word);
            assert_eq!(d.schedule(other), Schedule::INITIAL);
        }
        assert_eq!(d.set_preemption(ch, G::Unchanged, C::Cta), Err(22));
        for us in [1000, 12_345, 50_000] {
            d.set_timeslice(g, us).unwrap();
            for bad in [0, 999, 50_001, u32::MAX] {
                assert_eq!(d.set_timeslice(g, bad), Err(22));
                assert_eq!(d.timeslice(g), us);
                assert_eq!(d.timeslice(other), 1024);
            }
        }
        d.unbind_group(&mut f, ch, g).unwrap();
        assert_eq!(d.set_preemption(ch, G::Wfi, C::Wfi), Err(22));
        assert_eq!(d.bind_group(&mut f, copy, g), Err(22));
        d.bind_group(&mut f, ch, g).unwrap();
        assert_eq!(d.timeslice(g), 50_000);
        assert_eq!(d.schedule(g).fecs_compute(), 2);
        d.unbind_group(&mut f, ch, g).unwrap();
        f.nvgpu = Some(d);
        f.close(&mut t, gfd, &mut fs, |_| unreachable!()).unwrap();
        let mut d = f.nvgpu.take().unwrap();
        assert_eq!(d.schedule(g), Schedule::INITIAL);
        assert_eq!(d.timeslice(g), 1024);
        assert!(d.groups.is_empty());
        d.bind_group(&mut f, ch, other).unwrap();
        d.setup(ch, request()).unwrap();
        assert_eq!(
            d.allocate_context(&mut f, ch, 0xc3b5, true, |_, _, _| unreachable!()),
            Err(22)
        );
        d.allocate_context(&mut f, ch, 0xc3c0, true, |_, _, _| Ok(()))
            .unwrap();
        assert_eq!(d.schedule(other).fecs_compute(), 2);
        assert_eq!(d.set_preemption(ch, G::Unchanged, C::Cta), Err(22));
        f.nvgpu = Some(d);
        for fd in [afd, ofd, cfd, dfd] {
            f.close(&mut t, fd, &mut fs, |_| unreachable!()).unwrap();
        }
        f.assert_drained();
        fs.assert_drained();
    }

    #[test]
    fn copy_runlist_requires_separate_group_and_uses_only_the_copy_class() {
        let mut f = Files::new();
        let mut t = Fds::new();
        let mut d = driver();
        let mut open = |kind| {
            f.nvgpu_anonymous(&mut t, FileLimit::INITIAL, kind)
                .unwrap()
                .1
        };
        let a = open(Anonymous::AddressSpace);
        let g = open(Anonymous::Tsg);
        let ce = open(Anonymous::Tsg);
        let ch = open(Anonymous::Channel);
        let copy = open(Anonymous::Channel);
        d.add_space(a, space()).unwrap();
        d.open_channel(ch, None).unwrap();
        assert_eq!(d.open_channel(copy, Some(2)), Err(95));
        d.open_channel(copy, Some(1)).unwrap();
        d.bind_group(&mut f, ch, g).unwrap();
        d.bind_space(&mut f, ch, a).unwrap();
        d.bind_space(&mut f, copy, a).unwrap();
        assert_eq!(d.bind_group(&mut f, copy, g), Err(22));
        d.bind_group(&mut f, copy, ce).unwrap();
        d.setup(ch, request()).unwrap();
        d.setup(copy, request()).unwrap();
        assert_eq!(
            d.allocate_context(&mut f, copy, 0xc3c0, false, |_, _, _| unreachable!()),
            Err(22)
        );
        d.allocate_context(&mut f, copy, 0xc3b5, false, |owner, lane, _| {
            assert_eq!((owner, lane), (hardware_owner(a), 2));
            Ok(())
        })
        .unwrap();
        assert_eq!(d.channel(copy).unwrap().runlist, Runlist::Copy);
        assert_eq!(
            d.groups.iter().find(|g| g.ofd == ce).unwrap().context_space,
            None
        );
    }

    #[test]
    fn initialized_group_holds_one_vm_until_its_last_reference() {
        let mut arena = [0; 12288];
        let mut fs = Vfs::new(&mut arena);
        let mut f = Files::new();
        let mut t = Fds::new();
        let mut d = driver();
        let mut open = |kind| f.nvgpu_anonymous(&mut t, FileLimit::INITIAL, kind).unwrap();
        let (afd, a) = open(Anonymous::AddressSpace);
        let (bfd, b) = open(Anonymous::AddressSpace);
        let (gfd, g) = open(Anonymous::Tsg);
        let lanes = [open(Anonymous::Channel), open(Anonymous::Channel)];
        let (first_fd, first) = open(Anonymous::Channel);
        let (second_fd, second) = open(Anonymous::Channel);
        d.add_space(a, space()).unwrap();
        d.add_space(b, space()).unwrap();
        for (_, ch) in lanes {
            d.open_channel(ch, None).unwrap();
            d.bind_space(&mut f, ch, a).unwrap();
            d.bind_group(&mut f, ch, g).unwrap();
            d.setup(ch, request()).unwrap();
        }
        f.nvgpu = Some(d);
        f.close(&mut t, afd, &mut fs, |_| unreachable!()).unwrap();
        let mut d = f.nvgpu.take().unwrap();
        for ch in [lanes[0].1, lanes[0].1, lanes[1].1] {
            d.allocate_context(&mut f, ch, 0xc3c0, false, |_, _, _| Ok(()))
                .unwrap();
        }
        f.nvgpu = Some(d);
        for (fd, _) in lanes {
            f.close(&mut t, fd, &mut fs, |_| unreachable!()).unwrap();
        }
        let mut d = f.nvgpu.take().unwrap();
        assert!(d.space(a).is_ok());
        assert_eq!(d.take_retirement(), None);

        // Both binding orders must honor the VM of an initialized, empty TSG.
        d.open_channel(first, None).unwrap();
        d.bind_group(&mut f, first, g).unwrap();
        assert_eq!(d.bind_space(&mut f, first, b), Err(22));
        d.unbind_group(&mut f, first, g).unwrap();
        d.open_channel(second, None).unwrap();
        d.bind_space(&mut f, second, b).unwrap();
        assert_eq!(d.bind_group(&mut f, second, g), Err(22));

        // Exercise recursive close: channel drops the last TSG reference,
        // then the TSG drops the only remaining reference to the original AS.
        d.bind_group(&mut f, first, g).unwrap();
        f.nvgpu = Some(d);
        f.close(&mut t, gfd, &mut fs, |_| unreachable!()).unwrap();
        assert_eq!(f.nvgpu.as_mut().unwrap().take_retirement(), None);
        f.close(&mut t, first_fd, &mut fs, |_| unreachable!())
            .unwrap();
        let d = f.nvgpu.as_mut().unwrap();
        assert_eq!(d.take_retirement(), Some(hardware_owner(a)));
        assert_eq!(d.take_retirement(), None);
        assert!(d.space(a).is_err());
        assert!(d.space(b).is_ok());
        for fd in [bfd, second_fd] {
            f.close(&mut t, fd, &mut fs, |_| unreachable!()).unwrap();
        }
        f.assert_drained();
        fs.assert_drained();
    }

    #[test]
    fn groups_reject_conflicting_spaces_in_either_bind_order() {
        let mut arena = [0; 12288];
        let mut fs = Vfs::new(&mut arena);
        let mut f = Files::new();
        let mut t = Fds::new();
        let mut d = driver();
        let mut open = |kind| f.nvgpu_anonymous(&mut t, FileLimit::INITIAL, kind).unwrap();
        let (afd, a) = open(Anonymous::AddressSpace);
        let (bfd, b) = open(Anonymous::AddressSpace);
        let (gfd, g) = open(Anonymous::Tsg);
        let (cfd, c) = open(Anonymous::Channel);
        let (dfd, other) = open(Anonymous::Channel);
        d.add_space(a, space()).unwrap();
        d.add_space(b, space()).unwrap();
        d.open_channel(c, Some(0)).unwrap();
        d.open_channel(other, None).unwrap();
        d.bind_group(&mut f, c, g).unwrap();
        d.bind_space(&mut f, c, a).unwrap();
        d.bind_group(&mut f, other, g).unwrap();
        assert_eq!(d.bind_space(&mut f, other, b), Err(22));
        d.unbind_group(&mut f, other, g).unwrap();
        assert_eq!(d.unbind_group(&mut f, other, g), Err(22));
        d.bind_space(&mut f, other, b).unwrap();
        assert_eq!(d.bind_group(&mut f, other, g), Err(22));
        d.unbind_group(&mut f, c, g).unwrap();
        d.bind_group(&mut f, other, g).unwrap();
        d.setup(other, request()).unwrap();
        d.unbind_group(&mut f, other, g).unwrap();
        assert_eq!(
            d.allocate_context(&mut f, other, 0xc3c0, false, |_, _, _| unreachable!()),
            Err(22)
        );
        f.nvgpu = Some(d);
        for x in [dfd, cfd, gfd, bfd, afd] {
            f.close(&mut t, x, &mut fs, |_| unreachable!()).unwrap();
        }
        f.assert_drained();
        fs.assert_drained();
    }
}
