//! One owned GV11B channel on CE2, with its BAR2 and FIFO already initialized.
//!
//! Nouveau Volta channel lifecycle and the common runlist registers:
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/engine/fifo/uchan.c#L272-L299
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/engine/fifo/gk104.c#L425-L460
//! NVIDIA R32 GV11B ownership polling and TSG preempt:
//! https://github.com/OE4T/linux-nvgpu/blob/cd26a9e24802bf0c6be4c9d7faa112906c1b8977/drivers/gpu/nvgpu/gv11b/fifo_gv11b.c#L772-L890

use super::{BASE, Io};

#[cfg(any(test, keruba_gv11b_gr))]
#[path = "gr_fifo.rs"]
pub(super) mod gr;

const PBDMA_COUNT: u8 = 3;
const PBDMA_STRIDE: usize = 0x2000;

const FIFO_INTR: usize = 0x2100;
const USERD_TIMER: usize = 0x225c;
const RUNLIST_BASE: usize = 0x2270;
const RUNLIST_SUBMIT: usize = 0x2274;
const CE2_RUNLIST_BASE: usize = 0x2288;
const CE2_RUNLIST_STATUS: usize = 0x228c;
const SCHED_DISABLE: usize = 0x2630;
const PREEMPT: usize = 0x2634;
const CE2_ENGINE_STATUS: usize = 0x2648;
const PBDMA_STATUS: usize = 0x3080;
const PBDMA_BASE: usize = 0x40000;
const CCSR_INSTANCE: usize = 0x800000;
const CCSR_CHANNEL: usize = 0x800004;
const DOORBELL: usize = 0x810090;
const MMU_FAULT: usize = 0x100e60;
const CE2_INTR: usize = 0x104510;

const COHERENT: u32 = 2 << 28;
const INSTANCE_BIND: u32 = 1 << 31;
const INSTANCE_FIELDS: u32 = INSTANCE_BIND | (3 << 28) | 0x0fff_ffff;
const CHANNEL_ENABLE: u32 = 1;
const CHANNEL_NEXT: u32 = 1 << 1;
const CHANNEL_ENABLE_SET: u32 = 1 << 10;
const CHANNEL_ENABLE_CLEAR: u32 = 1 << 11;
const CHANNEL_FAULTS: u32 = (1 << 22) | (1 << 23);
const CHANNEL_STATUS: u32 = 0xf << 24;
const CHANNEL_BUSY: u32 = 1 << 28;
const CE2_RUNLIST_BIT: u32 = 1 << 1;
const CE2_RUNLIST_SELECT: u32 = 1 << 20;
const RUNLIST_LENGTH: u32 = 0xffff;
const PENDING: u32 = 1 << 20;
const PREEMPT_TSG0: u32 = 1 << 24;
const CONTEXT_STATUS: u32 = 7 << 13;
const ENGINE_BUSY: u32 = 1 << 31;

const POLL_US: u32 = 10;
const WAIT_US: u32 = 100_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidQueue,
    Busy,
    BindReadback,
    RunlistTimeout,
    NotOwned,
    DisableTimeout,
    PreemptTimeout,
    UnbindReadback,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PbdmaSnapshot {
    pub status: u32,
    pub gp_put: u32,
    pub gp_get: u32,
    pub gp_fetch: u32,
    pub pb_fetch: u32,
    pub intr: [u32; 2],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub instance: u32,
    pub channel: u32,
    pub runlist_base: u32,
    pub runlist_status: u32,
    pub scheduler: u32,
    pub preempt: u32,
    pub fifo_intr: u32,
    pub userd_timer: u32,
    pub engine_status: u32,
    pub pbdma: Option<PbdmaSnapshot>,
    pub ce_intr: u32,
    pub mmu_fault: u32,
}

/// The caller owns CHID 0, TSGID 0 and runlist 1 exclusively, serializes
/// FIFO accesses and verifies its CE2 engine 1 and PBDMA mapping.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Queue {
    pub pbdma: u8,
    pub ramin: u32,
    pub runlist: u32,
}

impl Queue {
    /// Bind published coherent RAMIN and a two-record runlist with empty USERD.
    ///
    /// InvalidQueue and Busy leave the registers untouched. After BindReadback
    /// or RunlistTimeout, retain all backing and recover the same queue.
    pub fn bind(&self, hw: &mut impl Io) -> Result<(), Error> {
        self.validate()?;
        if hw.read(BASE + CCSR_INSTANCE) & INSTANCE_FIELDS != 0
            || hw.read(BASE + CCSR_CHANNEL)
                & (CHANNEL_ENABLE | CHANNEL_NEXT | CHANNEL_BUSY | CHANNEL_STATUS | CHANNEL_FAULTS)
                != 0
            || hw.read(BASE + CE2_RUNLIST_STATUS) & (PENDING | RUNLIST_LENGTH) != 0
            || hw.read(BASE + SCHED_DISABLE) & CE2_RUNLIST_BIT != 0
            || hw.read(BASE + PREEMPT) & PENDING != 0
            || !self.idle(hw)
        {
            return Err(Error::Busy);
        }

        hw.barrier();
        hw.write(BASE + CCSR_INSTANCE, self.instance());
        hw.barrier();
        if hw.read(BASE + CCSR_INSTANCE) & INSTANCE_FIELDS != self.instance() {
            return Err(Error::BindReadback);
        }

        hw.write(BASE + CCSR_CHANNEL, CHANNEL_ENABLE_SET);
        hw.barrier();
        if !poll(hw, |hw| hw.read(BASE + CCSR_CHANNEL) & CHANNEL_ENABLE != 0) {
            return Err(Error::BindReadback);
        }

        hw.write(BASE + RUNLIST_BASE, COHERENT | (self.runlist >> 12));
        hw.barrier();
        hw.write(BASE + RUNLIST_SUBMIT, CE2_RUNLIST_SELECT | 2);
        hw.barrier();
        wait_runlist(hw)
    }

    /// Ring CHID 0 after bind succeeds and the caller publishes USERD GP_PUT.
    pub fn ring(&self, hw: &mut impl Io) {
        hw.barrier();
        hw.write(BASE + DOORBELL, 0);
    }

    /// CHID 0 is lent to individual render lanes. Check both address
    /// identities before a client doorbell, including after a rebind.
    #[cfg(any(test, keruba_gv11b_gr))]
    pub(super) fn check_copy(&self, hw: &mut impl Io) -> Result<(), Error> {
        if self.pbdma != 2
            || hw.read(BASE + CCSR_INSTANCE) & INSTANCE_FIELDS != self.instance()
            || hw.read(BASE + CCSR_CHANNEL) & (CHANNEL_ENABLE | CHANNEL_FAULTS) != CHANNEL_ENABLE
            || hw.read(BASE + CE2_RUNLIST_BASE) & 0x0fff_ffff != self.runlist >> 12
            || hw.read(BASE + CE2_RUNLIST_STATUS) & (PENDING | RUNLIST_LENGTH) != 2
            || hw.read(BASE + SCHED_DISABLE) & CE2_RUNLIST_BIT != 0
        {
            return Err(Error::NotOwned);
        }
        Ok(())
    }

    /// Disable the owned channel, preempt its TSG, and remove its runlist.
    ///
    /// The caller stops ringing before entry. Successful return permits
    /// release of the queue's backing. On error keep its backing live until
    /// a subsequent successful stop or recovery of the GPU.
    pub fn stop(&self, hw: &mut impl Io) -> Result<(), Error> {
        self.validate()?;
        if hw.read(BASE + CCSR_INSTANCE) & INSTANCE_FIELDS != self.instance() {
            return Err(Error::NotOwned);
        }

        hw.write(BASE + CCSR_CHANNEL, CHANNEL_ENABLE_CLEAR);
        hw.barrier();
        if !poll(hw, |hw| hw.read(BASE + CCSR_CHANNEL) & CHANNEL_ENABLE == 0) {
            return Err(Error::DisableTimeout);
        }

        let scheduler = hw.read(BASE + SCHED_DISABLE);
        hw.write(BASE + SCHED_DISABLE, scheduler | CE2_RUNLIST_BIT);
        hw.barrier();
        hw.write(BASE + PREEMPT, PREEMPT_TSG0);
        hw.barrier();
        if !poll(hw, |hw| {
            hw.read(BASE + PREEMPT) & PENDING == 0
                && self.idle(hw)
                && hw.read(BASE + CCSR_CHANNEL) & (CHANNEL_BUSY | CHANNEL_NEXT | CHANNEL_ENABLE)
                    == 0
        }) {
            return Err(Error::PreemptTimeout);
        }
        wait_runlist(hw)?;

        // Bind requires scheduling enabled on runlist 1. Restore that
        // bit once preempt completes, including after a retried stop.
        let scheduler = hw.read(BASE + SCHED_DISABLE);
        hw.write(BASE + SCHED_DISABLE, scheduler & !CE2_RUNLIST_BIT);
        hw.barrier();
        hw.write(BASE + RUNLIST_SUBMIT, CE2_RUNLIST_SELECT);
        hw.barrier();
        wait_runlist(hw)?;
        if !self.idle(hw)
            || hw.read(BASE + CCSR_CHANNEL) & (CHANNEL_BUSY | CHANNEL_NEXT | CHANNEL_ENABLE) != 0
        {
            return Err(Error::UnbindReadback);
        }

        hw.write(BASE + CCSR_INSTANCE, 0);
        hw.barrier();
        if hw.read(BASE + CCSR_INSTANCE) & INSTANCE_FIELDS != 0 {
            return Err(Error::UnbindReadback);
        }
        Ok(())
    }

    /// Read raw status without acknowledging interrupts or fault state.
    pub fn snapshot(&self, hw: &mut impl Io) -> Snapshot {
        let pbdma = (self.pbdma < PBDMA_COUNT).then(|| snapshot_pbdma(hw, self.pbdma));
        Snapshot {
            instance: hw.read(BASE + CCSR_INSTANCE),
            channel: hw.read(BASE + CCSR_CHANNEL),
            runlist_base: hw.read(BASE + CE2_RUNLIST_BASE),
            runlist_status: hw.read(BASE + CE2_RUNLIST_STATUS),
            scheduler: hw.read(BASE + SCHED_DISABLE),
            preempt: hw.read(BASE + PREEMPT),
            fifo_intr: hw.read(BASE + FIFO_INTR),
            userd_timer: hw.read(BASE + USERD_TIMER),
            engine_status: hw.read(BASE + CE2_ENGINE_STATUS),
            pbdma,
            ce_intr: hw.read(BASE + CE2_INTR),
            mmu_fault: hw.read(BASE + MMU_FAULT),
        }
    }

    fn validate(&self) -> Result<(), Error> {
        if self.pbdma >= PBDMA_COUNT
            || self.ramin == 0
            || self.runlist == 0
            || self.ramin == self.runlist
            || (self.ramin | self.runlist) & 0xfff != 0
        {
            return Err(Error::InvalidQueue);
        }
        Ok(())
    }

    fn instance(&self) -> u32 {
        INSTANCE_BIND | COHERENT | (self.ramin >> 12)
    }

    fn pbdma_status(&self, hw: &mut impl Io) -> u32 {
        pbdma_status(hw, self.pbdma)
    }

    fn idle(&self, hw: &mut impl Io) -> bool {
        self.pbdma_status(hw) & CONTEXT_STATUS == 0
            && hw.read(BASE + CE2_ENGINE_STATUS) & (CONTEXT_STATUS | ENGINE_BUSY) == 0
    }
}

fn pbdma_status(hw: &mut impl Io, pbdma: u8) -> u32 {
    hw.read(BASE + PBDMA_STATUS + usize::from(pbdma) * 4)
}

fn snapshot_pbdma(hw: &mut impl Io, pbdma: u8) -> PbdmaSnapshot {
    let base = BASE + PBDMA_BASE + usize::from(pbdma) * PBDMA_STRIDE;
    PbdmaSnapshot {
        status: pbdma_status(hw, pbdma),
        gp_put: hw.read(base),
        gp_get: hw.read(base + 0x14),
        gp_fetch: hw.read(base + 0x50),
        pb_fetch: hw.read(base + 0x54),
        intr: [hw.read(base + 0x108), hw.read(base + 0x148)],
    }
}

fn wait_runlist(hw: &mut impl Io) -> Result<(), Error> {
    if poll(hw, |hw| hw.read(BASE + CE2_RUNLIST_STATUS) & PENDING == 0) {
        Ok(())
    } else {
        Err(Error::RunlistTimeout)
    }
}

fn poll<H: Io>(hw: &mut H, mut ready: impl FnMut(&mut H) -> bool) -> bool {
    for _ in 0..WAIT_US / POLL_US {
        if ready(hw) {
            return true;
        }
        hw.delay_us(POLL_US);
    }
    ready(hw)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use self::std::{collections::BTreeMap, vec::Vec};
    use super::*;

    const QUEUE: Queue = Queue {
        pbdma: 2,
        ramin: 0x8200_1000,
        runlist: 0x8200_4000,
    };

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Action {
        Write(usize, u32),
        Barrier,
    }

    #[derive(Default)]
    struct Mock {
        registers: BTreeMap<usize, u32>,
        actions: Vec<Action>,
        delay: u32,
        hold_runlist: bool,
    }

    impl Mock {
        fn writes(&self) -> Vec<(usize, u32)> {
            self.actions
                .iter()
                .filter_map(|action| match *action {
                    Action::Write(offset, value) => Some((offset, value)),
                    Action::Barrier => None,
                })
                .collect()
        }
    }

    impl Io for Mock {
        fn read(&mut self, pa: usize) -> u32 {
            *self.registers.get(&(pa - BASE)).unwrap_or(&0)
        }

        fn write(&mut self, pa: usize, value: u32) {
            let offset = pa - BASE;
            self.actions.push(Action::Write(offset, value));
            match offset {
                CCSR_CHANNEL => {
                    let channel = self.registers.entry(offset).or_default();
                    if value == CHANNEL_ENABLE_SET {
                        *channel |= CHANNEL_ENABLE;
                    } else if value == CHANNEL_ENABLE_CLEAR {
                        *channel &= !CHANNEL_ENABLE;
                    }
                }
                RUNLIST_SUBMIT => {
                    let pending = if self.hold_runlist { PENDING } else { 0 };
                    self.registers
                        .insert(CE2_RUNLIST_STATUS, (value & RUNLIST_LENGTH) | pending);
                }
                PREEMPT => {
                    self.registers.insert(PREEMPT, 0);
                }
                _ => {
                    self.registers.insert(offset, value);
                }
            }
        }

        fn barrier(&mut self) {
            self.actions.push(Action::Barrier);
        }

        fn delay_us(&mut self, us: u32) {
            self.delay += us;
        }
    }

    #[test]
    fn binds_rings_and_stops_with_only_the_owned_registers() {
        let mut hw = Mock::default();
        // The other runlist is disabled and must stay disabled.
        hw.registers.insert(SCHED_DISABLE, 1);
        assert_eq!(QUEUE.bind(&mut hw), Ok(()));
        assert_eq!(QUEUE.snapshot(&mut hw).instance, 0xa008_2001);
        assert_eq!(QUEUE.snapshot(&mut hw).channel, 1);
        assert_eq!(
            hw.writes(),
            [
                (0x800000, 0xa008_2001),
                (0x800004, 0x400),
                (0x2270, 0x2008_2004),
                (0x2274, 0x0010_0002),
            ]
        );

        hw.actions.clear();
        QUEUE.ring(&mut hw);
        assert_eq!(hw.actions, [Action::Barrier, Action::Write(0x810090, 0)]);

        hw.actions.clear();
        assert_eq!(QUEUE.stop(&mut hw), Ok(()));
        assert_eq!(
            hw.writes(),
            [
                (0x800004, 0x800),
                (0x2630, 3),
                (0x2634, 0x0100_0000),
                (0x2630, 1),
                (0x2274, 0x0010_0000),
                (0x800000, 0),
            ]
        );
        let after = QUEUE.snapshot(&mut hw);
        assert_eq!(after.instance, 0);
        assert_eq!(after.channel, 0);
        assert_eq!(after.runlist_status, 0);
        assert_eq!(after.scheduler, 1);
    }

    #[test]
    fn checks_dma_bounds_and_pbdma_index() {
        for queue in [
            Queue { pbdma: 3, ..QUEUE },
            Queue { ramin: 0, ..QUEUE },
            Queue {
                runlist: 0,
                ..QUEUE
            },
            Queue {
                ramin: QUEUE.ramin + 1,
                ..QUEUE
            },
            Queue {
                runlist: QUEUE.runlist + 1,
                ..QUEUE
            },
            Queue {
                runlist: QUEUE.ramin,
                ..QUEUE
            },
        ] {
            let mut hw = Mock::default();
            assert_eq!(queue.bind(&mut hw), Err(Error::InvalidQueue));
            assert_eq!(queue.stop(&mut hw), Err(Error::InvalidQueue));
            assert!(hw.actions.is_empty());
        }

        let mut hw = Mock::default();
        let queue = Queue {
            pbdma: 0,
            ramin: 0xffff_f000,
            ..QUEUE
        };
        assert_eq!(queue.bind(&mut hw), Ok(()));
        assert_eq!(hw.writes()[0], (CCSR_INSTANCE, 0xa00f_ffff));
        assert!(
            Queue {
                pbdma: u8::MAX,
                ..QUEUE
            }
            .snapshot(&mut hw)
            .pbdma
            .is_none()
        );
    }

    #[test]
    fn only_the_published_ce2_queue_may_submit() {
        let mut hw = Mock::default();
        QUEUE.bind(&mut hw).unwrap();
        hw.registers
            .insert(CE2_RUNLIST_BASE, COHERENT | (QUEUE.runlist >> 12));
        assert_eq!(QUEUE.check_copy(&mut hw), Ok(()));
        for (offset, value) in [
            (CE2_RUNLIST_BASE, 0),
            (CCSR_INSTANCE, 0),
            (CCSR_CHANNEL, CHANNEL_ENABLE | CHANNEL_FAULTS),
            (CE2_RUNLIST_STATUS, PENDING | 2),
            (SCHED_DISABLE, CE2_RUNLIST_BIT),
        ] {
            let old = hw.registers.insert(offset, value).unwrap_or(0);
            hw.actions.clear();
            assert_eq!(QUEUE.check_copy(&mut hw), Err(Error::NotOwned));
            assert!(hw.actions.is_empty());
            hw.registers.insert(offset, old);
        }
    }

    #[test]
    fn busy_or_foreign_state_declines_before_writes() {
        for (offset, value) in [
            (CCSR_INSTANCE, 0xa000_0001),
            (CCSR_CHANNEL, CHANNEL_ENABLE),
            (CCSR_CHANNEL, CHANNEL_BUSY),
            (CCSR_CHANNEL, CHANNEL_FAULTS),
            (CE2_RUNLIST_STATUS, PENDING),
            (CE2_RUNLIST_STATUS, 2),
            (SCHED_DISABLE, CE2_RUNLIST_BIT),
            (PREEMPT, PENDING),
            (CE2_ENGINE_STATUS, ENGINE_BUSY),
            (PBDMA_STATUS + 8, 1 << 13),
        ] {
            let mut hw = Mock::default();
            hw.registers.insert(offset, value);
            assert_eq!(QUEUE.bind(&mut hw), Err(Error::Busy));
            assert!(hw.actions.is_empty());
        }

        let mut hw = Mock::default();
        hw.registers.insert(CCSR_INSTANCE, 0xa000_0001);
        assert_eq!(QUEUE.stop(&mut hw), Err(Error::NotOwned));
        assert!(hw.actions.is_empty());
    }

    #[test]
    fn runlist_timeout_uses_one_budget_and_retains_binding() {
        let mut hw = Mock {
            hold_runlist: true,
            ..Default::default()
        };
        assert_eq!(QUEUE.bind(&mut hw), Err(Error::RunlistTimeout));
        assert_eq!(hw.delay, WAIT_US);
        assert_eq!(hw.registers[&CCSR_INSTANCE], 0xa008_2001);
        assert_eq!(
            hw.writes().last(),
            Some(&(RUNLIST_SUBMIT, CE2_RUNLIST_SELECT | 2))
        );

        hw.hold_runlist = false;
        hw.registers.insert(CE2_RUNLIST_STATUS, 2);
        assert_eq!(QUEUE.stop(&mut hw), Ok(()));
        assert_eq!(hw.registers[&CCSR_INSTANCE], 0);
    }

    #[test]
    fn preempt_clear_without_engine_release_keeps_backing_owned() {
        let mut hw = Mock::default();
        assert_eq!(QUEUE.bind(&mut hw), Ok(()));
        hw.registers
            .insert(CE2_ENGINE_STATUS, ENGINE_BUSY | (1 << 13));
        hw.actions.clear();

        assert_eq!(QUEUE.stop(&mut hw), Err(Error::PreemptTimeout));
        assert_eq!(hw.delay, WAIT_US);
        assert_eq!(hw.registers[&CCSR_INSTANCE], 0xa008_2001);
        assert_eq!(hw.registers[&SCHED_DISABLE], CE2_RUNLIST_BIT);
        assert_eq!(hw.writes().last(), Some(&(PREEMPT, PREEMPT_TSG0)));

        hw.registers.insert(CE2_ENGINE_STATUS, 0);
        assert_eq!(QUEUE.stop(&mut hw), Ok(()));
        assert_eq!(hw.registers[&CCSR_INSTANCE], 0);
        assert_eq!(hw.registers[&SCHED_DISABLE], 0);
    }

    #[test]
    fn empty_runlist_timeout_keeps_the_channel_instance_bound() {
        let mut hw = Mock::default();
        assert_eq!(QUEUE.bind(&mut hw), Ok(()));
        hw.hold_runlist = true;
        hw.actions.clear();

        assert_eq!(QUEUE.stop(&mut hw), Err(Error::RunlistTimeout));
        assert_eq!(hw.delay, WAIT_US);
        assert_eq!(hw.registers[&CCSR_INSTANCE], 0xa008_2001);
        assert_eq!(hw.registers[&CCSR_CHANNEL] & CHANNEL_ENABLE, 0);
        assert_eq!(
            hw.writes().last(),
            Some(&(RUNLIST_SUBMIT, CE2_RUNLIST_SELECT))
        );
    }

    #[test]
    fn snapshot_reads_the_selected_pbdma_window() {
        let mut hw = Mock::default();
        for (offset, word) in [
            (0x3088, 1),
            (0x44000, 2),
            (0x44014, 3),
            (0x44050, 4),
            (0x44054, 5),
            (0x44108, 6),
            (0x44148, 7),
            (0x104510, 8),
            (0x100e60, 9),
        ] {
            hw.registers.insert(offset, word);
        }
        let state = QUEUE.snapshot(&mut hw);
        assert_eq!(
            state.pbdma,
            Some(PbdmaSnapshot {
                status: 1,
                gp_put: 2,
                gp_get: 3,
                gp_fetch: 4,
                pb_fetch: 5,
                intr: [6, 7],
            })
        );
        assert_eq!(state.ce_intr, 8);
        assert_eq!(state.mmu_fault, 9);
        assert!(hw.actions.is_empty());
    }
}
