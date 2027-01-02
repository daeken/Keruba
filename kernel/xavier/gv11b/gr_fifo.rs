//! One owned Xavier GR queue on runlist 0, with PFIFO and BAR2 already up.
//! R32 GV11B polls every PBDMA serving the runlist before retiring a TSG.
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/fifo_gv11b.c
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_fifo_gv11b.h

use super::*;

const CHID: u32 = 1;
const TSGID: u32 = 1;
const GR_INSTANCE: usize = CCSR_INSTANCE + 8 * CHID as usize;
const GR_CHANNEL: usize = CCSR_CHANNEL + 8 * CHID as usize;
const GR_RUNLIST_BASE: usize = 0x2280;
const GR_RUNLIST_STATUS: usize = 0x2284;
const GR_ENGINE_STATUS: usize = 0x2640;
// R32 hw_gr_gv11b.h and gr_gk20a.c's GR stall/nonstall handlers.
const GR_INTR: usize = 0x400100;
const GR_SEMAPHORE: u32 = 0x2;
const GR_ILLEGAL_METHOD: u32 = 0x10;
const GR_GPFIFO_CTL: usize = 0x400500;
const GR_FIFO_ACCESS: u32 = (1 << 16) | 1;
const GR_TRAPPED_ADDR: usize = 0x400704;
const GR_TRAPPED_DATA: usize = 0x400708;
const TRAPPED_METHOD: u32 = 0x3ffc;
const TRAPPED_PRIV_OR_DATAHIGH: u32 = (1 << 28) | (1 << 24);
const FE_OBJECT_TABLE: usize = 0x404200;
const GR_INTR_NONSTALL: usize = 0x400120;
const GR_NONSTALL_TRAP: u32 = 0x2;
const FECS_CURRENT_CTX: usize = 0x409b00;
const FECS_CONTEXT_PTR: u32 = 0x0fff_ffff;
const SKED_ESR_EN: usize = 0x407024;
const SKEDCHECK_18: u32 = 1 << 25;
const SM_L1TAG_CTRL: usize = 0x419bf0;
const ALWAYS_CUT_COLLECTOR: u32 = 1 << 28;
const SM_WARP_REPORT: usize = 0x419ea8;
const SM_GLOBAL_REPORT: usize = 0x419eac;
const PBDMA_MAP: usize = 0x2390;
const GR_RUNLIST_BIT: u32 = 1;
const RUNLIST_PTR: u32 = 0x0fff_ffff;
const GR_PBDMAS: [u8; 2] = [0, 1];
const PREEMPT_GR_TSG: u32 = PREEMPT_TSG0 | TSGID;
const RUNLIST_RECORDS: u32 = 2;
const LIVE_CHANNEL: u32 = CHANNEL_BUSY | CHANNEL_NEXT | CHANNEL_ENABLE;
const ENGINE_FAULT: u32 = 1 << 30;

/// Coalesced GR semaphore notifications observed on a submitted batch.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Events {
    pub semaphore: bool,
    pub nonstall: bool,
}

impl Events {
    pub fn merge(&mut self, other: Self) {
        self.semaphore |= other.semaphore;
        self.nonstall |= other.nonstall;
    }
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
    pub pbdma: [PbdmaSnapshot; 2],
    pub gr_intr: u32,
    pub gr_nonstall: u32,
    pub mmu_fault: u32,
}

impl Snapshot {
    /// Acknowledgeable status is limited to the two R32 notification bits
    /// during submission. Unexpected or out-of-band bits are still faults.
    pub fn events(self, submitted: bool) -> Option<Events> {
        let stall = if submitted { GR_SEMAPHORE } else { 0 };
        let nonstall = if submitted { GR_NONSTALL_TRAP } else { 0 };
        (self.gr_intr & !stall == 0 && self.gr_nonstall & !nonstall == 0).then_some(Events {
            semaphore: self.gr_intr & stall != 0,
            nonstall: self.gr_nonstall & nonstall != 0,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Idle,
    Binding,
    Active,
    Stopping,
    Unbound,
}

/// Exclusive CHID 1/TSGID 1 on GR engine 0. The caller also serializes
/// access to PFIFO's shared RUNLIST_BASE, runlist submit and preempt registers
/// with the CE owner. That serialization does not require CE2 to unbind.
#[must_use = "retire the GR queue before releasing its backing"]
pub struct Queue {
    ramin: u32,
    runlist: u32,
    state: State,
    submitted: bool,
}

impl Queue {
    pub fn new(ramin: u32, runlist: u32) -> Result<Self, Error> {
        if ramin == 0 || runlist == 0 || ramin == runlist || (ramin | runlist) & 0xfff != 0 {
            return Err(Error::InvalidQueue);
        }
        Ok(Self {
            ramin,
            runlist,
            state: State::Idle,
            submitted: false,
        })
    }

    /// Bind after successful golden save, normal-context publication and
    /// clearing FECS CURRENT_CTX. The two published runlist records name
    /// TSGID 1 and CHID 1. USERD starts empty. After a post-write error,
    /// retain the backing and use the same queue to retire the attempt.
    pub fn bind(&mut self, hw: &mut impl Io) -> Result<(), Error> {
        let map = [0, 1, 2].map(|index| hw.read(BASE + PBDMA_MAP + index * 4));
        if map != [1, 1, 2] {
            return Err(Error::InvalidQueue);
        }
        let ce_instance = hw.read(BASE + CCSR_INSTANCE);
        let ce_runlist = hw.read(BASE + CE2_RUNLIST_BASE);
        if ce_instance & INSTANCE_BIND != 0 && self.aliases_ce(ce_instance)
            || hw.read(BASE + CE2_RUNLIST_STATUS) & (RUNLIST_LENGTH | PENDING) != 0
                && self.aliases_ce(ce_runlist)
        {
            return Err(Error::InvalidQueue);
        }
        if self.state != State::Idle
            || hw.read(BASE + GR_INSTANCE) & INSTANCE_FIELDS != 0
            || hw.read(BASE + GR_CHANNEL) & (LIVE_CHANNEL | CHANNEL_STATUS | CHANNEL_FAULTS) != 0
            || hw.read(BASE + GR_RUNLIST_STATUS) & (PENDING | RUNLIST_LENGTH) != 0
            || hw.read(BASE + SCHED_DISABLE) & GR_RUNLIST_BIT != 0
            || hw.read(BASE + PREEMPT) & PENDING != 0
            || hw.read(BASE + GR_ENGINE_STATUS) & ENGINE_FAULT != 0
            || !idle(hw)
        {
            return Err(Error::Busy);
        }

        self.state = State::Binding;
        hw.barrier();
        hw.write(BASE + GR_INSTANCE, self.instance());
        hw.barrier();
        if hw.read(BASE + GR_INSTANCE) & INSTANCE_FIELDS != self.instance() {
            return Err(Error::BindReadback);
        }
        hw.write(BASE + GR_CHANNEL, CHANNEL_ENABLE_SET);
        hw.barrier();
        if !poll(hw, |hw| hw.read(BASE + GR_CHANNEL) & CHANNEL_ENABLE != 0) {
            return Err(Error::BindReadback);
        }

        self.submitted = true;
        hw.write(BASE + RUNLIST_BASE, COHERENT | (self.runlist >> 12));
        hw.barrier();
        hw.write(BASE + RUNLIST_SUBMIT, RUNLIST_RECORDS);
        hw.barrier();
        if !poll(hw, |hw| {
            hw.read(BASE + GR_RUNLIST_STATUS) & (PENDING | RUNLIST_LENGTH) == RUNLIST_RECORDS
        }) {
            return Err(Error::RunlistTimeout);
        }
        if !self.owns_runlist(hw) {
            return Err(Error::BindReadback);
        }
        self.state = State::Active;
        Ok(())
    }

    /// Ring CHID 1 after publishing its GPFIFO entries and USERD GP_PUT.
    /// The renderer owns command completion and fence validation.
    pub fn ring(&self, hw: &mut impl Io) -> Result<(), Error> {
        if !self.owns_active(hw) {
            return Err(Error::NotOwned);
        }
        hw.barrier();
        hw.write(BASE + DOORBELL, CHID);
        Ok(())
    }

    // The caller has validated the status snapshot and rung this queue.
    // W1C only the observed GR bits. PFIFO/PBDMA and other GR state is
    // untouched even if another fault appears after the snapshot.
    pub fn acknowledge_events(&self, hw: &mut impl Io, events: Events) -> Result<(), Error> {
        if !events.semaphore && !events.nonstall {
            return Ok(());
        }
        // R32 gk20a_gr_get_channel_from_ctx matches the instance pointer
        // even when unloading has cleared the FECS valid bit.
        if !self.owns_context(hw) {
            return Err(Error::NotOwned);
        }
        if events.semaphore {
            hw.write(BASE + GR_INTR, GR_SEMAPHORE);
        }
        if events.nonstall {
            hw.write(BASE + GR_INTR_NONSTALL, GR_NONSTALL_TRAP);
        }
        hw.barrier();
        Ok(())
    }

    /// Service one R32 GR software-method trap from the active submission.
    /// The caller has rung this GR queue and verified all unrelated faults.
    /// https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c#L1265-L1384
    pub fn handle_software(&self, hw: &mut impl Io) -> Result<(), Error> {
        self.check_software_trap(hw)?;
        // R32 gk20a_gr_isr stops FIFO method and semaphore access while it
        // samples the trapped method, then resumes both after handling it.
        let control = hw.read(BASE + GR_GPFIFO_CTL);
        hw.write(BASE + GR_GPFIFO_CTL, control & !GR_FIFO_ACCESS);
        hw.barrier();
        let result = self.handle_paused_software(hw);
        let paused = hw.read(BASE + GR_GPFIFO_CTL);
        hw.write(
            BASE + GR_GPFIFO_CTL,
            (paused & !GR_FIFO_ACCESS) | (control & GR_FIFO_ACCESS),
        );
        hw.barrier();
        if hw.read(BASE + GR_GPFIFO_CTL) & GR_FIFO_ACCESS != control & GR_FIFO_ACCESS {
            return Err(Error::BindReadback);
        }
        result
    }

    fn check_software_trap(&self, hw: &mut impl Io) -> Result<(), Error> {
        if !self.owns_context(hw) {
            return Err(Error::NotOwned);
        }
        let intr = hw.read(BASE + GR_INTR);
        if intr & GR_ILLEGAL_METHOD == 0 || intr & !(GR_ILLEGAL_METHOD | GR_SEMAPHORE) != 0 {
            return Err(Error::InvalidQueue);
        }
        Ok(())
    }

    fn handle_paused_software(&self, hw: &mut impl Io) -> Result<(), Error> {
        if hw.read(BASE + GR_GPFIFO_CTL) & GR_FIFO_ACCESS != 0 {
            return Err(Error::BindReadback);
        }
        self.check_software_trap(hw)?;
        let addr = hw.read(BASE + GR_TRAPPED_ADDR);
        let subchannel = ((addr >> 16) & 7) as usize;
        if subchannel >= 4 || addr & TRAPPED_PRIV_OR_DATAHIGH != 0 {
            return Err(Error::InvalidQueue);
        }
        let class = hw.read(BASE + FE_OBJECT_TABLE + 4 * subchannel) & 0xffff;
        let data = hw.read(BASE + GR_TRAPPED_DATA);
        match (class, addr & TRAPPED_METHOD) {
            (0xc3c0, 0x23c) | (0xc397, 0x10c0) => match data & 3 {
                1 => set_field(hw, SKED_ESR_EN, SKEDCHECK_18, false),
                2 => set_field(hw, SKED_ESR_EN, SKEDCHECK_18, true),
                _ => {}
            },
            (0xc3c0, 0x250) | (0xc397, 0x10c8) => {
                set_field(hw, SM_L1TAG_CTRL, ALWAYS_CUT_COLLECTOR, data & 1 != 0);
            }
            // NVC397_SET_SHADER_EXCEPTIONS in gv11b/gr_gv11b.h and
            // NVC0C0_SET_SHADER_EXCEPTIONS in gp10b/gr_gp10b.h.
            (0xc397 | 0xc3c0, 0x1528) => {
                // Same reporting masks as enable_reporting. Preserve the
                // ESR latches so this method cannot hide other faults.
                let (warp, global) = if data == 0 { (0, 0) } else { (0x04c5eb76, 4) };
                hw.write(BASE + SM_WARP_REPORT, warp);
                hw.write(BASE + SM_GLOBAL_REPORT, global);
            }
            _ => return Err(Error::InvalidQueue),
        }
        hw.barrier();
        hw.write(BASE + GR_INTR, GR_ILLEGAL_METHOD);
        hw.barrier();
        Ok(())
    }

    /// Retire an active queue or a post-write bind attempt. A single bounded
    /// delay budget covers all waits. No further doorbells are accepted once
    /// retirement starts. An error keeps all DMA backing pinned for retry or
    /// domain recovery. A preempt stall never clears PBDMA or global faults.
    pub fn stop(&mut self, hw: &mut impl Io) -> Result<(), Error> {
        if self.state == State::Idle {
            return Ok(());
        }
        if self.state == State::Unbound {
            return self.finish_unbind(hw);
        }
        self.state = State::Stopping;
        let bound = hw.read(BASE + GR_INSTANCE) & INSTANCE_FIELDS;
        if bound != self.instance() {
            // The first instance write can be rejected. Release only if
            // this attempt never published a runlist and nothing is live.
            if bound == 0
                && !self.submitted
                && hw.read(BASE + GR_CHANNEL) & (LIVE_CHANNEL | CHANNEL_STATUS | CHANNEL_FAULTS)
                    == 0
                && hw.read(BASE + GR_RUNLIST_STATUS) & (PENDING | RUNLIST_LENGTH) == 0
                && hw.read(BASE + SCHED_DISABLE) & GR_RUNLIST_BIT == 0
                && hw.read(BASE + PREEMPT) & PENDING == 0
                && idle(hw)
            {
                self.state = State::Idle;
                return Ok(());
            }
            return Err(Error::NotOwned);
        }
        if !self.may_remove_runlist(hw) {
            return Err(Error::NotOwned);
        }

        let mut budget = Budget(WAIT_US);
        hw.write(BASE + GR_CHANNEL, CHANNEL_ENABLE_CLEAR);
        hw.barrier();
        if !budget.wait(hw, |hw| hw.read(BASE + GR_CHANNEL) & CHANNEL_ENABLE == 0) {
            return Err(Error::DisableTimeout);
        }

        if !set_scheduler_blocked(hw, true) {
            return Err(Error::PreemptTimeout);
        }
        // Never clobber a pending request. This also covers retry after our
        // own previous preempt reached the deadline.
        if !budget.wait(hw, |hw| hw.read(BASE + PREEMPT) & PENDING == 0) {
            return Err(Error::PreemptTimeout);
        }
        hw.write(BASE + PREEMPT, PREEMPT_GR_TSG);
        hw.barrier();
        if !budget.wait(hw, |hw| {
            hw.read(BASE + PREEMPT) & PENDING == 0 && released(hw)
        }) {
            return Err(Error::PreemptTimeout);
        }
        if !budget.wait(hw, |hw| hw.read(BASE + GR_RUNLIST_STATUS) & PENDING == 0) {
            return Err(Error::RunlistTimeout);
        }
        if !self.may_remove_runlist(hw) {
            return Err(Error::NotOwned);
        }

        // Re-enable scheduling after preempt as on CE2. CHID 1 is already
        // disabled and cannot start again from the old list.
        if !set_scheduler_blocked(hw, false) {
            return Err(Error::UnbindReadback);
        }
        if self.submitted {
            hw.write(BASE + RUNLIST_SUBMIT, 0);
            hw.barrier();
            if !budget.wait(hw, |hw| {
                hw.read(BASE + GR_RUNLIST_STATUS) & (PENDING | RUNLIST_LENGTH) == 0
            }) {
                return Err(Error::RunlistTimeout);
            }
            self.submitted = false;
        }
        if !released(hw) || hw.read(BASE + GR_INSTANCE) & INSTANCE_FIELDS != self.instance() {
            return Err(Error::UnbindReadback);
        }
        hw.write(BASE + GR_INSTANCE, 0);
        hw.barrier();
        if hw.read(BASE + GR_INSTANCE) & INSTANCE_FIELDS != 0 {
            return Err(Error::UnbindReadback);
        }
        self.state = State::Unbound;
        self.finish_unbind(hw)
    }

    fn finish_unbind(&mut self, hw: &mut impl Io) -> Result<(), Error> {
        if hw.read(BASE + GR_INSTANCE) & INSTANCE_FIELDS != 0 {
            return Err(Error::NotOwned);
        }
        // R32's channel-local unbind cleanup clears only this CHID's flags.
        hw.write(BASE + GR_CHANNEL, CHANNEL_ENABLE_CLEAR | CHANNEL_FAULTS);
        hw.barrier();
        if hw.read(BASE + GR_CHANNEL) & (LIVE_CHANNEL | CHANNEL_STATUS | CHANNEL_FAULTS) != 0 {
            return Err(Error::UnbindReadback);
        }
        self.state = State::Idle;
        Ok(())
    }

    /// True while this attempt still owns DMA backing, including after a failed stop.
    pub fn retains_backing(&self) -> bool {
        self.state != State::Idle
    }

    /// Sample GR state and both PBDMAs without acknowledging faults.
    pub fn snapshot(&self, hw: &mut impl Io) -> Snapshot {
        Snapshot {
            instance: hw.read(BASE + GR_INSTANCE),
            channel: hw.read(BASE + GR_CHANNEL),
            runlist_base: hw.read(BASE + GR_RUNLIST_BASE),
            runlist_status: hw.read(BASE + GR_RUNLIST_STATUS),
            scheduler: hw.read(BASE + SCHED_DISABLE),
            preempt: hw.read(BASE + PREEMPT),
            fifo_intr: hw.read(BASE + FIFO_INTR),
            userd_timer: hw.read(BASE + USERD_TIMER),
            engine_status: hw.read(BASE + GR_ENGINE_STATUS),
            pbdma: GR_PBDMAS.map(|index| snapshot_pbdma(hw, index)),
            gr_intr: hw.read(BASE + GR_INTR),
            gr_nonstall: hw.read(BASE + GR_INTR_NONSTALL),
            mmu_fault: hw.read(BASE + MMU_FAULT),
        }
    }

    fn owns_context(&self, hw: &mut impl Io) -> bool {
        self.owns_active(hw)
            && hw.read(BASE + FECS_CURRENT_CTX) & FECS_CONTEXT_PTR == self.ramin >> 12
    }

    fn owns_active(&self, hw: &mut impl Io) -> bool {
        self.state == State::Active
            && hw.read(BASE + GR_INSTANCE) & INSTANCE_FIELDS == self.instance()
            && hw.read(BASE + GR_CHANNEL) & (CHANNEL_ENABLE | CHANNEL_FAULTS) == CHANNEL_ENABLE
            && hw.read(BASE + GR_RUNLIST_STATUS) & (PENDING | RUNLIST_LENGTH) == RUNLIST_RECORDS
            && self.owns_runlist(hw)
            && hw.read(BASE + SCHED_DISABLE) & GR_RUNLIST_BIT == 0
            && hw.read(BASE + GR_ENGINE_STATUS) & ENGINE_FAULT == 0
    }

    fn instance(&self) -> u32 {
        INSTANCE_BIND | COHERENT | (self.ramin >> 12)
    }

    fn owns_runlist(&self, hw: &mut impl Io) -> bool {
        hw.read(BASE + GR_RUNLIST_BASE) & RUNLIST_PTR == self.runlist >> 12
    }

    fn may_remove_runlist(&self, hw: &mut impl Io) -> bool {
        let length = hw.read(BASE + GR_RUNLIST_STATUS) & RUNLIST_LENGTH;
        length == 0 || (length == RUNLIST_RECORDS && self.submitted && self.owns_runlist(hw))
    }

    fn aliases_ce(&self, descriptor: u32) -> bool {
        let page = descriptor & RUNLIST_PTR;
        page == self.ramin >> 12 || page == self.runlist >> 12
    }
}

fn set_field(hw: &mut impl Io, offset: usize, mask: u32, enabled: bool) {
    let addr = BASE + offset;
    let value = hw.read(addr) & !mask;
    hw.write(addr, value | if enabled { mask } else { 0 });
}

fn set_scheduler_blocked(hw: &mut impl Io, block: bool) -> bool {
    let old = hw.read(BASE + SCHED_DISABLE);
    let bit = if block { GR_RUNLIST_BIT } else { 0 };
    let next = (old & !GR_RUNLIST_BIT) | bit;
    if old != next {
        hw.write(BASE + SCHED_DISABLE, next);
        hw.barrier();
    }
    hw.read(BASE + SCHED_DISABLE) & GR_RUNLIST_BIT == bit
}

fn idle(hw: &mut impl Io) -> bool {
    hw.read(BASE + GR_ENGINE_STATUS) & (CONTEXT_STATUS | ENGINE_BUSY) == 0
        && GR_PBDMAS
            .into_iter()
            .all(|index| pbdma_status(hw, index) & CONTEXT_STATUS == 0)
}

fn released(hw: &mut impl Io) -> bool {
    idle(hw) && hw.read(BASE + GR_CHANNEL) & LIVE_CHANNEL == 0
}

struct Budget(u32);

impl Budget {
    fn wait<H: Io>(&mut self, hw: &mut H, mut ready: impl FnMut(&mut H) -> bool) -> bool {
        loop {
            if ready(hw) {
                return true;
            }
            if self.0 == 0 {
                return false;
            }
            self.0 -= POLL_US;
            hw.delay_us(POLL_US);
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use self::std::{collections::BTreeMap, vec, vec::Vec};
    use super::*;

    const RAMIN: u32 = 0x8201_0000;
    const RUNLIST: u32 = 0x8201_1000;
    const CE_INSTANCE_WORD: u32 = 0xa008_2012;
    const CE_RUNLIST_WORD: u32 = 0x2008_2013;

    struct Mock {
        regs: BTreeMap<usize, u32>,
        writes: Vec<(usize, u32)>,
        delay: u32,
        disable_at: u32,
        hold_runlist: bool,
        reject_instance: bool,
        reject_enable: bool,
        barriers: usize,
        write_barriers: Vec<usize>,
        fail_pause: bool,
        change_on_pause: Option<(usize, u32)>,
    }

    impl Mock {
        fn with_ce() -> Self {
            Self {
                regs: [
                    (PBDMA_MAP, 1),
                    (PBDMA_MAP + 4, 1),
                    (PBDMA_MAP + 8, 2),
                    (CCSR_INSTANCE, CE_INSTANCE_WORD),
                    (CCSR_CHANNEL, CHANNEL_ENABLE),
                    (CE2_RUNLIST_BASE, CE_RUNLIST_WORD),
                    (CE2_RUNLIST_STATUS, 2),
                ]
                .into_iter()
                .collect(),
                writes: Vec::new(),
                delay: 0,
                disable_at: 0,
                hold_runlist: false,
                reject_instance: false,
                reject_enable: false,
                barriers: 0,
                write_barriers: Vec::new(),
                fail_pause: false,
                change_on_pause: None,
            }
        }

        fn read_offset(&self, offset: usize) -> u32 {
            self.regs.get(&offset).copied().unwrap_or(0)
        }

        fn assert_ce_bound(&self) {
            assert_eq!(self.regs[&CCSR_INSTANCE], CE_INSTANCE_WORD);
            assert_eq!(self.regs[&CCSR_CHANNEL], CHANNEL_ENABLE);
            assert_eq!(self.regs[&CE2_RUNLIST_BASE], CE_RUNLIST_WORD);
            assert_eq!(self.regs[&CE2_RUNLIST_STATUS], 2);
            assert!(self.writes.iter().all(|&(register, word)| match register {
                GR_INSTANCE | GR_CHANNEL | RUNLIST_BASE => true,
                RUNLIST_SUBMIT => matches!(word, 0 | RUNLIST_RECORDS),
                PREEMPT => word == PREEMPT_GR_TSG,
                SCHED_DISABLE => word & CE2_RUNLIST_BIT == 0,
                DOORBELL => word == CHID,
                _ => false,
            }));
        }
    }

    impl Io for Mock {
        fn read(&mut self, pa: usize) -> u32 {
            self.read_offset(pa - BASE)
        }

        fn write(&mut self, pa: usize, value: u32) {
            let offset = pa - BASE;
            self.writes.push((offset, value));
            self.write_barriers.push(self.barriers);
            match offset {
                GR_INTR => {
                    *self.regs.entry(GR_INTR).or_default() &= !value;
                }
                GR_GPFIFO_CTL if value & GR_FIFO_ACCESS == 0 => {
                    if !self.fail_pause {
                        self.regs.insert(offset, value);
                    }
                    if let Some((reg, value)) = self.change_on_pause.take() {
                        self.regs.insert(reg, value);
                    }
                }
                GR_INSTANCE if self.reject_instance => {}
                GR_CHANNEL => {
                    let channel = self.regs.entry(GR_CHANNEL).or_default();
                    if value & CHANNEL_ENABLE_SET != 0 && !self.reject_enable {
                        *channel |= CHANNEL_ENABLE;
                    }
                    if value & CHANNEL_ENABLE_CLEAR != 0 && self.delay >= self.disable_at {
                        *channel &= !CHANNEL_ENABLE;
                    }
                    *channel &= !(value & CHANNEL_FAULTS);
                }
                RUNLIST_SUBMIT => {
                    assert_eq!(value & !RUNLIST_LENGTH, 0);
                    if value != 0 {
                        self.regs
                            .insert(GR_RUNLIST_BASE, self.read_offset(RUNLIST_BASE));
                    }
                    self.regs.insert(
                        GR_RUNLIST_STATUS,
                        value | if self.hold_runlist { PENDING } else { 0 },
                    );
                }
                PREEMPT => {
                    self.regs.insert(PREEMPT, 0);
                }
                _ => {
                    self.regs.insert(offset, value);
                }
            }
        }

        fn barrier(&mut self) {
            self.barriers += 1;
        }

        fn delay_us(&mut self, us: u32) {
            self.delay += us;
            if self.disable_at != 0 && self.delay >= self.disable_at {
                *self.regs.entry(GR_CHANNEL).or_default() &= !CHANNEL_ENABLE;
            }
        }
    }

    const FIFO_CTL: u32 = GR_FIFO_ACCESS | 0x8000_0080;

    fn software_trap(class: u32, addr: u32, data: u32) -> (Mock, Queue) {
        let mut hw = Mock::with_ce();
        let mut queue = Queue::new(RAMIN, RUNLIST).unwrap();
        queue.bind(&mut hw).unwrap();
        queue.ring(&mut hw).unwrap();
        hw.writes.clear();
        hw.write_barriers.clear();
        hw.barriers = 0;
        let object = FE_OBJECT_TABLE + 4 * (((addr >> 16) & 7) as usize);
        hw.regs.extend([
            (FECS_CURRENT_CTX, queue.instance()),
            (GR_TRAPPED_ADDR, addr),
            (GR_TRAPPED_DATA, data),
            (GR_INTR, GR_ILLEGAL_METHOD | GR_SEMAPHORE),
            (GR_GPFIFO_CTL, FIFO_CTL),
            (object, 0x9000_0000 | class),
        ]);
        (hw, queue)
    }

    #[test]
    fn software_skedcheck_decodes_both_classes_and_leaves_semaphore_pending() {
        for (class, addr) in [(0xc3c0, 0x1023c), (0xc397, 0x310c0)] {
            for (data, expected) in [
                (0, None),
                (1, Some(0)),
                (0x102, Some(SKEDCHECK_18)),
                (3, None),
            ] {
                let (mut hw, queue) = software_trap(class, addr, data);
                let other = 0x10c0;
                let before = if expected == Some(SKEDCHECK_18) {
                    0
                } else {
                    SKEDCHECK_18
                };
                hw.regs.insert(SKED_ESR_EN, other | before);
                assert_eq!(queue.handle_software(&mut hw), Ok(()));
                assert_eq!(hw.regs[&SKED_ESR_EN], other | expected.unwrap_or(before));
                assert_eq!(hw.regs[&GR_INTR], GR_SEMAPHORE);
                assert_eq!(hw.regs[&GR_GPFIFO_CTL], FIFO_CTL);
                assert_eq!(
                    hw.writes.first(),
                    Some(&(GR_GPFIFO_CTL, FIFO_CTL & !GR_FIFO_ACCESS))
                );
                assert_eq!(hw.writes.last(), Some(&(GR_GPFIFO_CTL, FIFO_CTL)));
                assert_eq!(hw.writes[hw.writes.len() - 2], (GR_INTR, GR_ILLEGAL_METHOD));
                assert_eq!(
                    hw.write_barriers,
                    if expected.is_none() {
                        vec![0, 2, 3]
                    } else {
                        vec![0, 1, 2, 3]
                    }
                );
                assert_eq!(hw.barriers, 4);
            }
        }
    }

    #[test]
    fn software_cut_collector_restores_fifo_fields_on_both_classes() {
        for (class, addr) in [(0xc3c0, 0x20250), (0xc397, 0x110c8)] {
            for (data, expected) in [(0x20, 0), (0x21, ALWAYS_CUT_COLLECTOR)] {
                let (mut hw, queue) = software_trap(class, addr, data);
                let changes = (FIFO_CTL & !GR_FIFO_ACCESS) | 0x100;
                hw.change_on_pause = Some((GR_GPFIFO_CTL, changes));
                hw.regs
                    .insert(SM_L1TAG_CTRL, 0xa416 | (ALWAYS_CUT_COLLECTOR ^ expected));
                assert_eq!(queue.handle_software(&mut hw), Ok(()));
                assert_eq!(
                    hw.writes,
                    [
                        (GR_GPFIFO_CTL, FIFO_CTL & !GR_FIFO_ACCESS),
                        (SM_L1TAG_CTRL, 0xa416 | expected),
                        (GR_INTR, GR_ILLEGAL_METHOD),
                        (GR_GPFIFO_CTL, FIFO_CTL | 0x100),
                    ],
                );
                assert_eq!(hw.regs[&GR_INTR], GR_SEMAPHORE);
            }
        }
    }

    #[test]
    fn software_shader_exceptions_change_only_reporting_masks() {
        for class in [0xc397, 0xc3c0] {
            for (data, warp, global) in [(0, 0, 0), (1, 0x04c5eb76, 4)] {
                let (mut hw, queue) = software_trap(class, 0x1528, data);
                assert_eq!(queue.handle_software(&mut hw), Ok(()));
                assert_eq!(
                    hw.writes,
                    [
                        (GR_GPFIFO_CTL, FIFO_CTL & !GR_FIFO_ACCESS),
                        (SM_WARP_REPORT, warp),
                        (SM_GLOBAL_REPORT, global),
                        (GR_INTR, GR_ILLEGAL_METHOD),
                        (GR_GPFIFO_CTL, FIFO_CTL),
                    ]
                );
            }
        }
    }

    #[test]
    fn software_rejects_foreign_and_mixed_faults_without_writes() {
        for (reg, bad, result) in [
            (FECS_CURRENT_CTX, 0xa008_2011, Error::NotOwned),
            (GR_INSTANCE, 0xa008_2011, Error::NotOwned),
            (GR_RUNLIST_BASE, 0x2008_2010, Error::NotOwned),
            (GR_INTR, GR_ILLEGAL_METHOD | 0x20, Error::InvalidQueue),
            (GR_INTR, GR_SEMAPHORE, Error::InvalidQueue),
        ] {
            let (mut hw, queue) = software_trap(0xc3c0, 0x1023c, 1);
            hw.regs.insert(reg, bad);
            assert_eq!(queue.handle_software(&mut hw), Err(result));
            assert!(hw.writes.is_empty());
        }
    }

    #[test]
    fn software_unknown_methods_and_failed_pause_restore_fifo_without_ack() {
        for (class, addr, fail_pause, new_ctx, error) in [
            (0xc3c0, 0x0238, false, false, Error::InvalidQueue),
            (0xc397, 0x023c, false, false, Error::InvalidQueue),
            (0xc3b5, 0x023c, false, false, Error::InvalidQueue),
            (0xc3c0, 0x4023c, false, false, Error::InvalidQueue),
            (0xc3c0, 0x1000023c, false, false, Error::InvalidQueue),
            (0xc3c0, 0x023c, true, false, Error::BindReadback),
            (0xc3c0, 0x023c, false, true, Error::NotOwned),
        ] {
            let (mut hw, queue) = software_trap(class, addr, 1);
            hw.fail_pause = fail_pause;
            if new_ctx {
                hw.change_on_pause = Some((FECS_CURRENT_CTX, 0xa008_2011));
            }
            assert_eq!(queue.handle_software(&mut hw), Err(error));
            assert_eq!(
                hw.writes,
                [
                    (GR_GPFIFO_CTL, FIFO_CTL & !GR_FIFO_ACCESS),
                    (GR_GPFIFO_CTL, FIFO_CTL)
                ]
            );
            assert_eq!(hw.regs[&GR_INTR], GR_ILLEGAL_METHOD | GR_SEMAPHORE);
            assert_eq!(hw.regs[&GR_GPFIFO_CTL], FIFO_CTL);
        }
    }

    #[test]
    fn binds_rings_and_retires_gr_without_touching_bound_ce2() {
        let mut hw = Mock::with_ce();
        let mut queue = Queue::new(RAMIN, RUNLIST).unwrap();
        assert_eq!(queue.ring(&mut hw), Err(Error::NotOwned));
        assert_eq!(queue.bind(&mut hw), Ok(()));
        assert_eq!(queue.ring(&mut hw), Ok(()));
        assert_eq!(
            hw.writes,
            [
                (0x800008, 0xa008_2010),
                (0x80000c, 0x400),
                (0x2270, 0x2008_2011),
                (0x2274, 2),
                (0x810090, 1),
            ]
        );
        hw.writes.clear();
        assert_eq!(queue.stop(&mut hw), Ok(()));
        assert_eq!(
            hw.writes,
            [
                (0x80000c, 0x800),
                (0x2630, 1),
                (0x2634, 0x0100_0001),
                (0x2630, 0),
                (0x2274, 0),
                (0x800008, 0),
                (0x80000c, 0xc0_0800),
            ]
        );
        assert_eq!(queue.ring(&mut hw), Err(Error::NotOwned));
        assert_eq!(queue.stop(&mut hw), Ok(()));
        hw.assert_ce_bound();
    }

    #[test]
    fn never_changes_foreign_route_or_a_ce_backing_page() {
        for (ramin, runlist) in [(0, RUNLIST), (RAMIN, 3), (RAMIN, RAMIN)] {
            assert!(matches!(
                Queue::new(ramin, runlist),
                Err(Error::InvalidQueue)
            ));
        }
        let mut hw = Mock::with_ce();
        for (ramin, runlist) in [(0x8201_2000, RUNLIST), (RAMIN, 0x8201_3000)] {
            let mut queue = Queue::new(ramin, runlist).unwrap();
            assert_eq!(queue.bind(&mut hw), Err(Error::InvalidQueue));
        }
        let mut queue = Queue::new(RAMIN, RUNLIST).unwrap();
        hw.regs.insert(PBDMA_MAP + 4, 3);
        assert_eq!(queue.bind(&mut hw), Err(Error::InvalidQueue));
        hw.regs.insert(PBDMA_MAP + 4, 1);
        for offset in [PBDMA_STATUS, PBDMA_STATUS + 4] {
            hw.regs.insert(offset, 1 << 13);
            assert_eq!(queue.bind(&mut hw), Err(Error::Busy));
            hw.regs.remove(&offset);
        }
        assert!(hw.writes.is_empty());
    }

    #[test]
    fn retires_a_rejected_instance_write_and_an_unacknowledged_enable() {
        let mut hw = Mock::with_ce();
        hw.reject_instance = true;
        let mut queue = Queue::new(RAMIN, RUNLIST).unwrap();
        assert_eq!(queue.bind(&mut hw), Err(Error::BindReadback));
        assert_eq!(queue.stop(&mut hw), Ok(()));
        assert_eq!(hw.writes, [(GR_INSTANCE, queue.instance())]);
        hw.reject_instance = false;
        hw.reject_enable = true;
        assert_eq!(queue.bind(&mut hw), Err(Error::BindReadback));
        assert_eq!(hw.delay, WAIT_US);
        assert_eq!(queue.stop(&mut hw), Ok(()));
        assert_eq!(hw.read_offset(GR_INSTANCE), 0);
        assert!(
            !hw.writes
                .iter()
                .any(|&(register, _)| register == RUNLIST_SUBMIT)
        );
        hw.assert_ce_bound();
    }

    #[test]
    fn retirement_needs_both_pbdmas_and_counts_all_waits_toward_one_budget() {
        let mut hw = Mock::with_ce();
        let mut queue = Queue::new(RAMIN, RUNLIST).unwrap();
        queue.bind(&mut hw).unwrap();
        hw.disable_at = 30_000;
        hw.regs.insert(PBDMA_STATUS + 4, (7 << 13) | (TSGID << 16));
        hw.writes.clear();
        assert_eq!(queue.stop(&mut hw), Err(Error::PreemptTimeout));
        assert_eq!(hw.delay, WAIT_US);
        assert_eq!(hw.read_offset(GR_INSTANCE), queue.instance());
        assert_eq!(hw.read_offset(SCHED_DISABLE), GR_RUNLIST_BIT);
        assert_eq!(queue.ring(&mut hw), Err(Error::NotOwned));
        assert_eq!(hw.writes.last(), Some(&(PREEMPT, PREEMPT_GR_TSG)));
        hw.regs.remove(&(PBDMA_STATUS + 4));
        assert_eq!(queue.stop(&mut hw), Ok(()));
        hw.assert_ce_bound();
    }

    #[test]
    fn pending_preempt_and_empty_runlist_timeout_keep_backing_alive() {
        let mut hw = Mock::with_ce();
        let mut queue = Queue::new(RAMIN, RUNLIST).unwrap();
        hw.hold_runlist = true;
        assert_eq!(queue.bind(&mut hw), Err(Error::RunlistTimeout));
        assert_eq!(hw.delay, WAIT_US);
        hw.regs.insert(PREEMPT, PREEMPT_TSG0 | PENDING);
        hw.writes.clear();
        assert_eq!(queue.stop(&mut hw), Err(Error::PreemptTimeout));
        assert!(!hw.writes.iter().any(|&(offset, _)| offset == PREEMPT));
        hw.regs.insert(PREEMPT, 0);
        hw.regs.insert(GR_RUNLIST_STATUS, RUNLIST_RECORDS);
        assert_eq!(queue.stop(&mut hw), Err(Error::RunlistTimeout));
        assert_eq!(hw.read_offset(GR_INSTANCE), queue.instance());
        assert_eq!(hw.read_offset(GR_CHANNEL) & CHANNEL_ENABLE, 0);
        hw.hold_runlist = false;
        hw.regs.insert(GR_RUNLIST_STATUS, 0);
        assert_eq!(queue.stop(&mut hw), Ok(()));
        hw.assert_ce_bound();
    }

    #[test]
    fn snapshots_gr_and_both_pbdmas_read_only() {
        let mut hw = Mock::with_ce();
        for i in [0, 1] {
            let base = PBDMA_BASE + i * PBDMA_STRIDE;
            for (offset, word) in [
                (0, 2),
                (0x14, 3),
                (0x50, 4),
                (0x54, 5),
                (0x108, 6),
                (0x148, 7),
            ] {
                hw.regs.insert(base + offset, 10 * i as u32 + word);
            }
            hw.regs.insert(PBDMA_STATUS + i * 4, 10 * i as u32 + 1);
        }
        hw.regs.insert(GR_INTR, 0x7654);
        hw.regs.insert(GR_INTR_NONSTALL, 0x2);
        hw.regs.insert(MMU_FAULT, 0x1234);
        let queue = Queue::new(RAMIN, RUNLIST).unwrap();
        let state = queue.snapshot(&mut hw);
        assert_eq!(
            state.pbdma,
            [
                PbdmaSnapshot {
                    status: 1,
                    gp_put: 2,
                    gp_get: 3,
                    gp_fetch: 4,
                    pb_fetch: 5,
                    intr: [6, 7]
                },
                PbdmaSnapshot {
                    status: 11,
                    gp_put: 12,
                    gp_get: 13,
                    gp_fetch: 14,
                    pb_fetch: 15,
                    intr: [16, 17]
                },
            ]
        );
        assert_eq!(state.gr_intr, 0x7654);
        assert_eq!(state.gr_nonstall, 0x2);
        assert_eq!(state.mmu_fault, 0x1234);
        assert!(hw.writes.is_empty());
    }
}
