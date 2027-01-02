//! Production Xavier graphics controller startup. Poll with MC delivery
//! masked while the single boot owner has the graphics domain powered.
//!
//! NVIDIA nvgpu 2c441a83d44857b71a599acfe76395942ea936bf, R32.6.1:
//! gk20a/gr_gk20a.c (init_gr_reset_enable_hw, load_falcon_bind_instblk,
//! wait_ctxsw_ready), gm20b/gr_gm20b.c (load_ctxsw_ucode) and
//! gp10b/pmu_gp10b.c (load_falcon_ucode).
use super::{BASE, Io, gr_methods, gr_tables, netlist, pmu};
use gr_tables::{Idle, Operation, RegisterTable};

const FIFO_GR_STATUS: usize = BASE + 0x2640;
const INTR: usize = BASE + 0x400100;
const INTR_EN: usize = BASE + 0x40013c;
const GPFIFO_CTL: usize = BASE + 0x400500;
const ENGINE: usize = BASE + 0x40060c;
const STATUS: usize = BASE + 0x400700;
const FECS: usize = BASE + 0x409000;
const GPCCS: usize = BASE + 0x41a000;
const DMA: usize = 0x10c;
const START: usize = 0x130;
const ARB: usize = FECS + 0x400;
const MAIL0: usize = FECS + 0x800;
const MAIL1: usize = FECS + 0x804;
const CLEAR0: usize = FECS + 0x840;
const CLEAR6: usize = FECS + 0x858;
const PTR: usize = FECS + 0xa0c;
const CMD: usize = FECS + 0xa10;
const ADDR: usize = FECS + 0xa24;
const CURRENT: usize = FECS + 0xb00;
const NEW: usize = FECS + 0xb04;
const WAIT_US: u32 = 100_000;

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Instance,
    Power,
    Table(gr_tables::Error),
    Operation,
    Scrubbing,
    Busy,
    Arbiter(u32, u32),
    Bootstrap(pmu::Error),
    Method(gr_methods::Error),
}

type Result<T> = core::result::Result<T, Error>;
type Log<'a> = dyn FnMut(&'static str, [u32; 4]) + 'a;

fn poll(hw: &mut impl Io, mut remaining: u32, mut ready: impl FnMut(&mut dyn Io) -> bool) -> bool {
    let mut delay = 5;
    loop {
        if ready(hw) {
            hw.barrier();
            return true;
        }
        if remaining == 0 {
            return false;
        }
        let step = remaining.min(delay);
        hw.delay_us(step);
        remaining -= step;
        delay = (delay * 2).min(200);
    }
}

fn is_idle(io: &mut dyn Io, what: Idle) -> bool {
    let status = io.read(STATUS);
    if status == u32::MAX {
        return false;
    }
    if what == Idle::FrontEnd {
        return status & 4 == 0;
    }
    let fifo = io.read(FIFO_GR_STATUS);
    let engine = io.read(ENGINE);
    fifo != u32::MAX
        && engine != u32::MAX
        && ((fifo >> 13) & 7 == 0 || (fifo & 0x8000 == 0 && engine & 1 == 0))
}

pub fn idle(hw: &mut impl Io, what: Idle, budget: u32) -> bool {
    poll(hw, budget, |io| is_idle(io, what))
}

pub fn wait(hw: &mut impl Io, what: Idle, maximum: u32, budget: &mut u32) -> bool {
    let mut allowance = maximum.min(*budget);
    let mut delay = 10;
    loop {
        if is_idle(hw, what) {
            hw.barrier();
            return true;
        }
        if allowance == 0 {
            return false;
        }
        let step = allowance.min(delay);
        hw.delay_us(step);
        *budget -= step;
        allowance -= step;
        delay = (delay * 2).min(200);
    }
}

fn prepare(hw: &mut impl Io, net: &netlist::Netlist<'_>) -> Result<u32> {
    let ops = gr_tables::registers(net, RegisterTable::NonContext).map_err(Error::Table)?;
    hw.write(GPFIFO_CTL, 0x10001);
    hw.write(INTR_EN, 0);
    hw.write(INTR, !0);
    let mut count = 0;
    for op in ops {
        let Operation::Write { offset, value } = op else {
            return Err(Error::Operation);
        };
        hw.write(BASE + offset as usize, value);
        count += 1;
    }
    hw.barrier();
    if !poll(hw, WAIT_US, |io| {
        (io.read(FECS + DMA) | io.read(GPCCS + DMA)) & 6 == 0
    }) {
        return Err(Error::Scrubbing);
    }
    if !idle(hw, Idle::Graphics, WAIT_US) {
        return Err(Error::Busy);
    }
    Ok(count)
}

fn arb_idle(hw: &mut impl Io, command: bool) -> Result<()> {
    if (!command || poll(hw, WAIT_US, |io| io.read(CMD) & 31 == 0))
        && poll(hw, WAIT_US, |io| io.read(ARB) & 0x1000 == 0)
    {
        return Ok(());
    }
    Err(Error::Arbiter(hw.read(CMD), hw.read(ARB)))
}

fn bind(hw: &mut impl Io, inst: u32) -> Result<()> {
    if inst < 0x8000_0000 || inst & 4095 != 0 {
        return Err(Error::Instance);
    }
    let page = inst >> 12;
    arb_idle(hw, false)?;
    hw.write(ADDR, 0);
    hw.write(NEW, 0xa0000000 | page);
    hw.write(PTR, 0x20000000 | page);
    hw.barrier();
    hw.write(CMD, 7);
    hw.barrier();
    arb_idle(hw, true)?;
    // CURRENT uses the full target field mask in R32's temporary bind.
    hw.write(CURRENT, 0xb0000000 | page);
    hw.write(CMD, 5);
    hw.barrier();
    arb_idle(hw, true)
}

pub struct Registers<'a, I>(pub &'a mut I);
impl<I: Io> gr_methods::Registers for Registers<'_, I> {
    fn read(&mut self, offset: usize) -> u32 {
        self.0.read(BASE + offset)
    }
    fn write(&mut self, offset: usize, value: u32) {
        self.0.write(BASE + offset, value)
    }
    fn barrier(&mut self) {
        self.0.barrier()
    }
    fn delay_us(&mut self, us: u32) {
        self.0.delay_us(us)
    }
}

// R32 gr_gk20a_init_golden_ctx_image: reset the three classes of
// context state while leaving the already running engines enabled.
pub fn reset_context(hw: &mut impl Io) -> Result<()> {
    const FE_POWER: usize = BASE + 0x404170;
    const RESET: usize = FECS + 0x614;
    fn select(hw: &mut impl Io, mode: u32) -> bool {
        hw.write(FE_POWER, 0x10 | mode);
        hw.barrier();
        poll(hw, WAIT_US, |io| io.read(FE_POWER) & 0x10 == 0)
    }
    if !select(hw, 2) {
        return Err(Error::Power);
    }
    for ctl in [0x70, 0x770] {
        hw.write(RESET, ctl);
        hw.barrier();
        let _ = hw.read(RESET);
        hw.delay_us(10);
    }
    if !select(hw, 0) {
        return Err(Error::Power);
    }
    hw.write(BASE + 0x40802c, 1);
    hw.barrier();
    Ok(())
}

pub fn release_context(hw: &mut impl Io) {
    hw.write(CURRENT, 0);
    hw.barrier();
}

fn handshake(hw: &mut impl Io, log: &mut Log<'_>) -> Result<gr_methods::ContextSizes> {
    hw.write(GPCCS + START, 2);
    hw.write(CLEAR0, !0);
    hw.write(MAIL1, 1);
    hw.write(CLEAR6, !0);
    hw.barrier();
    hw.write(FECS + START, 2);
    hw.barrier();
    gr_methods::Fecs::new(&mut Registers(hw), 1_000_000)
        .wait_ready()
        .map_err(Error::Method)?;
    log(
        "FECS ready mailboxes and intr",
        [
            hw.read(MAIL0),
            hw.read(MAIL1),
            hw.read(INTR),
            hw.read(CURRENT),
        ],
    );
    hw.write(CURRENT, 0);
    hw.barrier();
    let mut regs = Registers(hw);
    let mut methods = gr_methods::Fecs::new(&mut regs, WAIT_US);
    methods.set_watchdog().map_err(Error::Method)?;
    let sizes = methods.query_sizes().map_err(Error::Method)?;
    log(
        "FECS golden/ZCULL/PM bytes",
        [
            sizes.golden_bytes,
            sizes.zcull_bytes,
            sizes.pm_bytes,
            hw.read(INTR),
        ],
    );
    Ok(sizes)
}

pub fn start(
    hw: &mut impl Io,
    net: &netlist::Netlist<'_>,
    queues: pmu::Queues,
    inst: u32,
    mut log: impl FnMut(&'static str, [u32; 4]),
) -> Result<gr_methods::ContextSizes> {
    let status = (|| {
        let count = prepare(hw, net)?;
        log(
            "prepared writes/engine/fifo/intr",
            [
                count,
                hw.read(ENGINE),
                hw.read(FIFO_GR_STATUS),
                hw.read(INTR),
            ],
        );
        bind(hw, inst)?;
        log(
            "FECS arbiter instance/current/command/status",
            [inst, hw.read(CURRENT), hw.read(CMD), hw.read(ARB)],
        );
        queues
            .start_graphics(hw, &mut log)
            .map_err(Error::Bootstrap)?;
        handshake(hw, &mut log)
    })();
    if status.is_err() {
        log(
            "FECS status/mailboxes/intr",
            [hw.read(ARB), hw.read(MAIL0), hw.read(MAIL1), hw.read(INTR)],
        );
        log(
            "FECS and GPCCS control and DMA",
            [
                hw.read(FECS + 0x100),
                hw.read(FECS + DMA),
                hw.read(GPCCS + 0x100),
                hw.read(GPCCS + DMA),
            ],
        );
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Mock {
        registers: BTreeMap<usize, u32>,
        writes: Vec<(usize, u32)>,
        elapsed: u32,
        hold: bool,
    }

    impl Io for Mock {
        fn read(&mut self, addr: usize) -> u32 {
            self.registers.get(&addr).copied().unwrap_or(0)
        }
        fn write(&mut self, addr: usize, val: u32) {
            self.writes.push((addr, val));
            if addr == BASE + 0x404170 && !self.hold {
                return;
            }
            if addr == CMD && !self.hold {
                return;
            }
            if addr == CLEAR0 {
                self.registers.insert(MAIL0, 0);
            }
            if addr == FECS + START && !self.hold {
                self.registers.insert(MAIL0, 1);
            }
            if addr == FECS + 0x504 {
                let result = match val {
                    0x21 => 1,
                    0x10 => 0x40000,
                    0x16 => 0x400,
                    0x25 => 0x500,
                    _ => panic!("unexpected method"),
                };
                self.registers.insert(MAIL0, result);
            }
            self.registers.insert(addr, val);
        }
        fn barrier(&mut self) {}
        fn delay_us(&mut self, us: u32) {
            self.elapsed += us;
        }
    }

    #[test]
    fn temporary_bind_requires_a_valid_page_and_both_acknowledgements() {
        let mut hw = Mock::default();
        for addr in [0, 0x1000, 0x8123_0001] {
            assert_eq!(bind(&mut hw, addr), Err(Error::Instance));
        }
        assert!(hw.writes.is_empty());
        bind(&mut hw, 0x82a71000).unwrap();
        assert_eq!(
            hw.writes,
            [
                (ADDR, 0),
                (NEW, 0xa0082a71),
                (PTR, 0x20082a71),
                (CMD, 7),
                (CURRENT, 0xb0082a71),
                (CMD, 5)
            ]
        );
        hw.hold = true;
        hw.writes.clear();
        assert_eq!(bind(&mut hw, 0x82a71000), Err(Error::Arbiter(7, 0)));
        assert_eq!(hw.writes.last(), Some(&(CMD, 7)));
        assert_eq!(hw.elapsed, WAIT_US);
    }

    #[test]
    fn progress_requires_the_expected_engine_state() {
        let mut hw = Mock::default();
        hw.registers
            .extend([(STATUS, 4), (ENGINE, 1), (FIFO_GR_STATUS, 1 << 13)]);
        assert!(!idle(&mut hw, Idle::FrontEnd, 12));
        assert_eq!(hw.elapsed, 12);
        let mut budget = 27;
        assert!(!wait(&mut hw, Idle::FrontEnd, 25, &mut budget));
        assert_eq!(budget, 2);
        assert!(!wait(&mut hw, Idle::FrontEnd, 25, &mut budget));
        assert_eq!((budget, hw.elapsed), (0, 39));
        assert!(!idle(&mut hw, Idle::Graphics, 0));
        hw.registers.insert(ENGINE, 0);
        assert!(idle(&mut hw, Idle::Graphics, 0));
        hw.registers.insert(FIFO_GR_STATUS, 0x8000);
        assert!(!idle(&mut hw, Idle::Graphics, 0));
        hw.registers.insert(STATUS, !0);
        assert!(!idle(&mut hw, Idle::FrontEnd, 0));
    }

    #[test]
    fn context_clear_never_resets_an_engine_and_waits_for_fe_power() {
        let mut hw = Mock::default();
        reset_context(&mut hw).unwrap();
        assert_eq!(
            hw.writes,
            [
                (BASE + 0x404170, 0x12),
                (FECS + 0x614, 0x70),
                (FECS + 0x614, 0x770),
                (BASE + 0x404170, 0x10),
                (BASE + 0x40802c, 1)
            ]
        );
        assert_eq!(hw.elapsed, 20);
        hw.writes.clear();
        hw.hold = true;
        assert_eq!(reset_context(&mut hw), Err(Error::Power));
        assert_eq!(hw.writes, [(BASE + 0x404170, 0x12)]);
    }

    #[test]
    fn both_start_in_order_before_watchdog_and_size_queries() {
        let mut hw = Mock::default();
        let sizes = handshake(&mut hw, &mut |_, _| {}).unwrap();
        assert_eq!(
            sizes,
            gr_methods::ContextSizes {
                golden_bytes: 0x40000,
                zcull_bytes: 0x400,
                pm_bytes: 0x500
            }
        );
        assert_eq!(
            hw.writes[..6],
            [
                (GPCCS + START, 2),
                (CLEAR0, !0),
                (MAIL1, 1),
                (CLEAR6, !0),
                (FECS + START, 2),
                (CURRENT, 0)
            ]
        );
        assert_eq!(
            hw.writes
                .iter()
                .filter_map(|&(addr, val)| (addr == FECS + 0x504).then_some(val))
                .collect::<Vec<_>>(),
            [0x21, 0x10, 0x16, 0x25]
        );
    }
}
