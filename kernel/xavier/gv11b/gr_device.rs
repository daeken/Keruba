//! Device and bound golden-context register programming for production GV11B.
//! BAR0 byte offsets and silicon defaults follow NVIDIA nvgpu R32.6.1,
//! revision 2c441a83d44857b71a599acfe76395942ea936bf.
//! [Device and golden ordering](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L4559-L4701),
//! [golden replay](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c#L1570-L1658),
//! [GV11B callbacks](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/gr_gv11b.c),
//! [read coalescing](https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gm20b/gr_gm20b.c#L1439-L1452).
//!
//! After startup and size discovery call `prepare`, set the platform PRIV
//! timeout, call `enable_reporting`, perform enabled ECC scrubs, then call
//! `enable_exceptions`, install ZBC/CBC state and call `load_device`.
//! `load_golden` runs later with a bound channel, before saving its image.
//! The caller serializes exclusive access, implements waits, and handles
//! platform hooks, mapping, clock/power transitions, and recovery on error.

use super::gr_buffers::{Program, SM_WARP_ESR_REPORT_MASK, TIMESLICE_REGISTERS};
use super::gr_tables::{self, Idle, Operation, RegisterTable};
use super::gr_topology::Topology;
use super::netlist::Netlist;

const FE_GO_IDLE_TIMEOUT: u32 = 0x404154;
const PROD_TIMEOUT: u32 = 0x1800;
const VEIDS: u32 = 64;

/// Read and write must complete one ordered access. Wait must return false on
/// timeout or access failure and honor both the given bound and any caller
/// deadline. The per-wait bound is a driver policy in microseconds.
pub trait RegisterIo {
    fn read(&mut self, offset: u32) -> Option<u32>;
    fn write(&mut self, offset: u32, value: u32) -> bool;
    fn wait_idle(&mut self, condition: Idle, max_us: u32) -> bool;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stepping {
    T194A01,
    Later,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cause {
    Read(u32),
    Write(u32),
    NonProductionMmu,
    Wait(Idle),
    Table(gr_tables::Error),
    ClockGating,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error {
    pub cause: Cause,
    /// At least one attempt to clear bundle override or restore FE timeout failed.
    pub cleanup_failed: bool,
}

impl From<Cause> for Error {
    fn from(cause: Cause) -> Self {
        Self {
            cause,
            cleanup_failed: false,
        }
    }
}

impl From<gr_tables::Error> for Error {
    fn from(error: gr_tables::Error) -> Self {
        Cause::Table(error).into()
    }
}

fn read(io: &mut impl RegisterIo, offset: u32) -> Result<u32, Error> {
    io.read(offset)
        .filter(|v| *v != u32::MAX)
        .ok_or_else(|| Cause::Read(offset).into())
}

fn write(io: &mut impl RegisterIo, offset: u32, value: u32) -> Result<(), Error> {
    io.write(offset, value)
        .then_some(())
        .ok_or_else(|| Cause::Write(offset).into())
}

fn update(io: &mut impl RegisterIo, offset: u32, mask: u32, field: u32) -> Result<(), Error> {
    let prev = read(io, offset)?;
    write(io, offset, (prev & !mask) | field)
}

fn wait(io: &mut impl RegisterIo, condition: Idle) -> Result<(), Error> {
    io.wait_idle(condition, 100_000)
        .then_some(())
        .ok_or_else(|| Cause::Wait(condition).into())
}

fn replay(io: &mut impl RegisterIo, ops: impl Iterator<Item = Operation>) -> Result<(), Error> {
    for op in ops {
        match op {
            Operation::Write { offset, value } => write(io, offset, value)?,
            Operation::Wait(condition) => wait(io, condition)?,
        }
    }
    Ok(())
}

fn topology_writes(
    io: &mut impl RegisterIo,
    produce: impl FnOnce(&mut dyn FnMut(u32, u32)),
) -> Result<(), Error> {
    let mut result = Ok(());
    produce(&mut |offset, value| {
        if result.is_ok() {
            result = write(io, offset, value);
        }
    });
    result
}

/// Mirror the FB MMU's production settings into GPCs, select master PE, set
/// the ZCULL geometry. The FB registers are read only. Reject MMU bypass or
/// debug mode before issuing the first write.
pub fn prepare(io: &mut impl RegisterIo, topology: &Topology) -> Result<(), Error> {
    let ctrl = read(io, 0x100c80)?;
    let debug_ctrl = read(io, 0x100cc4)?;
    if ctrl & (1 << 31) != 0 || debug_ctrl & (1 << 16) != 0 {
        return Err(Cause::NonProductionMmu.into());
    }
    let debug_wr = read(io, 0x100cc8)?;
    let debug_rd = read(io, 0x100ccc)?;
    let master_pe = read(io, 0x503018)?;
    for (offset, value) in [
        (0x418880, ctrl & 0xfb00_087f),
        (0x418890, 0),
        (0x418894, 0), // No GPC MMU performance filters
        (0x4188b0, debug_ctrl),
        (0x4188b4, debug_wr),
        (0x4188b8, debug_rd),
        (0x503018, master_pe | 1),
    ] {
        write(io, offset, value)?;
    }
    topology_writes(io, |emit| topology.zcull_registers(emit))
}

/// GR FIFO access and ordinary interrupt/exception reporting. An interrupt
/// handler must be ready before this call. R32 clears SM global ESR twice.
pub fn enable_reporting(io: &mut impl RegisterIo) -> Result<(), Error> {
    for (offset, value) in [
        (0x400500, 0x10001),
        (0x400100, u32::MAX),
        (0x40013c, u32::MAX),
        (0x409c24, 0x007f0002), // FECS host interrupt enables
    ] {
        write(io, offset, value)?;
    }
    // FE, MEMFMT, PD, SCC, DS, SSYNC, MME hardware warning registers.
    for offset in [
        0x404000, 0x404600, 0x406018, 0x408030, 0x405840, 0x405a14, 0x404490,
    ] {
        write(io, offset, 0xc0000000)?;
    }
    for (offset, value) in [
        (0x419eb4, u32::MAX),
        (0x419eb4, u32::MAX),
        (SM_WARP_ESR_REPORT_MASK, 0x04c5eb76),
        (0x419eac, 4), // Warp/global ESR report masks
        (0x419d0c, 0x12),
        (0x41ac94, 0x000fc004), // Four possible TPCs in the GPC
    ] {
        write(io, offset, value)?;
    }
    Ok(())
}

/// After the platform's fuse-selected ECC scrub, route exceptions for one GPC.
pub fn enable_exceptions(io: &mut impl RegisterIo) -> Result<(), Error> {
    for (offset, value) in [(0x400134, 0), (0x400130, 1), (0x400138, 0x010001bf)] {
        write(io, offset, value)?;
    }
    Ok(())
}

fn timeslice_and_floorsweep(
    io: &mut impl RegisterIo,
    topology: &Topology,
    stepping: Stepping,
) -> Result<(), Error> {
    let mut current = [0; TIMESLICE_REGISTERS.len()];
    // The five samples precede any update. R32 reads PD, DS, MPC, then PE.
    for i in [2, 3, 4, 0, 1] {
        current[i] = read(io, TIMESLICE_REGISTERS[i].offset)?;
    }
    for (reg, sampled) in TIMESLICE_REGISTERS.iter().zip(current) {
        let reg = reg.enable(sampled);
        write(io, reg.offset, reg.value)?;
    }
    update(io, 0x419bd8, 0x700, 0x100)?; // SM TEXIO ARM 63:48 matching
    if stepping == Stepping::T194A01 {
        update(io, 0x41bec4, 3, 0)?; // CBM alpha and beta invalidations
        update(io, 0x408000, 1 << 9, 1 << 9)?; // SCC pagepool invalidates
        update(io, 0x418e9c, 1 << 16, 0)?; // SWDX spill cache management
    }
    update(io, 0x419ba4, 0x1800, 0x1000)?; // SM dispatch re_suppress
    topology_writes(io, |emit| topology.floorsweep_registers(emit))
}

fn restore(
    io: &mut impl RegisterIo,
    offset: u32,
    value: u32,
    previous: Result<(), Error>,
) -> Result<(), Error> {
    if io.write(offset, value) {
        previous
    } else {
        let mut error = previous
            .err()
            .unwrap_or_else(|| Cause::Write(offset).into());
        error.cleanup_failed = true;
        Err(error)
    }
}

fn with_timeout_disabled<I: RegisterIo>(
    io: &mut I,
    work: impl FnOnce(&mut I) -> Result<(), Error>,
) -> Result<(), Error> {
    let result = write(io, FE_GO_IDLE_TIMEOUT, 0).and_then(|()| work(io));
    restore(io, FE_GO_IDLE_TIMEOUT, PROD_TIMEOUT, result)?;
    wait(io, Idle::Graphics)
}

/// Final device setup after ZBC/CBC. SW_CTX and MME are preflighted before
/// changing the device. This phase does not initialize a channel or VEIDs.
pub fn load_device(
    io: &mut impl RegisterIo,
    topology: &Topology,
    stepping: Stepping,
    net: &Netlist<'_>,
) -> Result<(), Error> {
    let ctx = gr_tables::registers(net, RegisterTable::Context)?;
    let methods = gr_tables::methods(net)?;
    update(io, 0x419a3c, (1 << 2) | (1 << 4), 0)?; // LG/SU read coalescing
    replay(io, ctx)?;
    wait(io, Idle::Graphics)?;
    update(io, 0x400088, 1 << 27, 0)?; // GFXP WFI timeout unit in microseconds
    with_timeout_disabled(io, |io| {
        timeslice_and_floorsweep(io, topology, stepping)?;
        wait(io, Idle::Graphics)
    })?;
    replay(io, methods)
}

/// Replay the ordinary bound golden context. Pass the platform GR block-level
/// clock-gating hook. It returns true when the requested production settings
/// are installed or the platform has no hook. Caller clears SCC and binds
/// the channel beforehand, then saves and synchronizes the image on success.
pub fn load_golden<I: RegisterIo>(
    io: &mut I,
    topology: &Topology,
    stepping: Stepping,
    net: &Netlist<'_>,
    buffers: &Program,
    clock_gating: impl FnOnce(&mut I) -> bool,
) -> Result<(), Error> {
    let ctx = gr_tables::registers(net, RegisterTable::Context)?;
    let methods = gr_tables::methods(net)?;
    let bundles = gr_tables::bundles(net, VEIDS)?;
    wait(io, Idle::Graphics)?;
    replay(io, ctx)?;
    update(io, 0x400088, 1 << 27, 0)?;
    if !clock_gating(io) {
        return Err(Cause::ClockGating.into());
    }
    wait(io, Idle::Graphics)?;
    with_timeout_disabled(io, |io| {
        for reg in buffers.registers() {
            write(io, reg.offset, reg.value)?;
        }
        timeslice_and_floorsweep(io, topology, stepping)?;
        wait(io, Idle::Graphics)?;
        if let Err(error) = replay(io, bundles) {
            let mut result = Err(error);
            for op in gr_tables::bundle_cleanup() {
                if let Operation::Write { offset, value } = op {
                    result = restore(io, offset, value, result);
                }
            }
            return result;
        }
        Ok(())
    })?;
    replay(io, methods)
}

#[cfg(test)]
mod tests {
    use super::super::{
        gr_buffers::Addresses,
        netlist::{REQUIRED_SECTIONS, Section},
    };
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Event {
        Read(u32),
        Write(u32, u32),
        Wait(Idle),
        Gate,
    }

    #[derive(Default)]
    struct Mock {
        regs: BTreeMap<u32, u32>,
        trace: Vec<Event>,
        fail_wait: Option<Idle>,
        fail_write: Option<(u32, u32)>,
    }
    impl RegisterIo for Mock {
        fn read(&mut self, addr: u32) -> Option<u32> {
            self.trace.push(Event::Read(addr));
            Some(self.regs.get(&addr).copied().unwrap_or(0))
        }
        fn write(&mut self, addr: u32, data: u32) -> bool {
            self.trace.push(Event::Write(addr, data));
            if self.fail_write == Some((addr, data)) {
                return false;
            }
            self.regs.insert(addr, data);
            true
        }
        fn wait_idle(&mut self, which: Idle, us: u32) -> bool {
            assert_eq!(us, 100_000);
            self.trace.push(Event::Wait(which));
            self.fail_wait != Some(which)
        }
    }

    fn topology() -> Topology {
        Topology::from_registers(0x40004, [5, 10], 2).unwrap()
    }
    fn buffers() -> Program {
        Program::new(
            Addresses {
                bundle: 0x100000,
                page_pool: 0x103000,
                attributes: 0x123000,
                patch: 0x1a3000,
                priv_access_map: 0x1a7000,
            },
            [5, 10],
            1 << 32,
        )
        .unwrap()
    }
    fn fixture(ctx: u32, veid: u32) -> Vec<u8> {
        let count = REQUIRED_SECTIONS.len();
        let mut data = vec![0; 8 + 12 * count];
        data[4..8].copy_from_slice(&(count as u32).to_le_bytes());
        for (i, id) in REQUIRED_SECTIONS.into_iter().enumerate() {
            let words: &[u32] = match id {
                Section::SwCtxLoad => &[ctx, 27, 0xdeaf],
                Section::SwNonCtxLoad => &[0x404080, 0],
                Section::SwBundleInit => &[0xe100, 1],
                Section::SwVeidBundleInit => &[veid, 2],
                Section::SwMethodInit => &[0x0080_c397, 0x9876],
                Section::SwBundle64Init => &[0, 0, 0],
                _ => &[1],
            };
            let fields = [id as u32, 4 * words.len() as u32, data.len() as u32];
            for (k, word) in fields.iter().enumerate() {
                let pos = 8 + 12 * i + 4 * k;
                data[pos..pos + 4].copy_from_slice(&word.to_le_bytes());
            }
            for word in words {
                data.extend_from_slice(&word.to_le_bytes());
            }
        }
        data
    }

    #[test]
    fn production_mmu_inputs_checked_before_first_write() {
        for (addr, value, cause) in [
            (0x100c80, 1 << 31, Cause::NonProductionMmu),
            (0x100cc4, 1 << 16, Cause::NonProductionMmu),
            (0x100ccc, u32::MAX, Cause::Read(0x100ccc)),
            (0x503018, u32::MAX, Cause::Read(0x503018)),
        ] {
            let mut io = Mock::default();
            io.regs.insert(addr, value);
            assert_eq!(prepare(&mut io, &topology()), Err(cause.into()));
            assert!(io.trace.iter().all(|e| matches!(e, Event::Read(_))));
        }
        let mut io = Mock::default();
        io.regs.extend([
            (0x100c80, 0x7fff_ffff),
            (0x100cc4, 0x24),
            (0x100cc8, 0x1000),
            (0x100ccc, 0x2000),
            (0x503018, 0xa6),
        ]);
        prepare(&mut io, &topology()).unwrap();
        assert_eq!(io.regs[&0x418880], 0x7b00_087f);
        assert_eq!(io.regs[&0x4188b0], 0x24);
        assert_eq!(io.regs[&0x4188b4], 0x1000);
        assert_eq!(io.regs[&0x4188b8], 0x2000);
        assert_eq!(io.regs[&0x503018], 0xa7);
        assert_eq!(io.regs[&0x418980], 0x3210);
        assert!(
            io.trace
                .iter()
                .all(|e| !matches!(e,Event::Write(a,_) if *a < 0x400000))
        );
    }

    #[test]
    fn all_timeslices_sampled_before_write_and_revision_specific_rmw() {
        use Event::{Read, Write};
        for stepping in [Stepping::T194A01, Stepping::Later] {
            let mut io = Mock::default();
            for addr in [0x419bd8, 0x41bec4, 0x408000, 0x418e9c, 0x419ba4] {
                io.regs.insert(addr, 0xa5a5_995b);
            }
            for reg in TIMESLICE_REGISTERS {
                io.regs.insert(reg.offset, 0x40);
            }
            timeslice_and_floorsweep(&mut io, &topology(), stepping).unwrap();
            assert_eq!(
                &io.trace[..10],
                &[
                    Read(0x4064c0),
                    Read(0x405800),
                    Read(0x419c00),
                    Read(0x41980c),
                    Read(0x41be08),
                    Write(0x41980c, 0x50),
                    Write(0x41be08, 0x44),
                    Write(0x4064c0, 0x80000040),
                    Write(0x405800, 0x08000040),
                    Write(0x419c00, 0x48)
                ]
            );
            assert_eq!(io.regs[&0x419bd8], 0xa5a5_995b & !0x700 | 0x100);
            assert_eq!(io.regs[&0x419ba4], 0xa5a5_995b & !0x1800 | 0x1000);
            let a01 = stepping == Stepping::T194A01;
            assert_eq!(io.trace.contains(&Write(0x41bec4, 0xa5a5_9958)), a01);
            assert_eq!(io.trace.contains(&Write(0x408000, 0xa5a5_9b5b)), a01);
            assert_eq!(io.trace.contains(&Write(0x418e9c, 0xa5a4_995b)), a01);
            assert_eq!(io.regs[&0x40a200], 15);
        }
    }

    #[test]
    fn golden_preflight_order_veids_and_cleanup_on_failed_wait() {
        use Event::{Gate, Wait, Write};
        let bytes = fixture(0x404080, 0x123);
        let net = Netlist::parse(&bytes).unwrap();
        let gate = |io: &mut Mock| {
            io.trace.push(Gate);
            true
        };
        let mut io = Mock::default();
        load_golden(
            &mut io,
            &topology(),
            Stepping::Later,
            &net,
            &buffers(),
            gate,
        )
        .unwrap();
        assert_eq!(
            &io.trace[..7],
            &[
                Wait(Idle::Graphics),
                Write(0x404080, 0xdeaf),
                Event::Read(0x400088),
                Write(0x400088, 0),
                Gate,
                Wait(Idle::Graphics),
                Write(FE_GO_IDLE_TIMEOUT, 0)
            ]
        );
        for (i, reg) in buffers().registers().iter().enumerate() {
            assert_eq!(io.trace[7 + i], Write(reg.offset, reg.value));
        }
        let triggers: Vec<_> = io
            .trace
            .iter()
            .filter_map(|evt| match evt {
                Write(0x400200, a) => Some(*a),
                _ => None,
            })
            .collect();
        let mut expected = vec![0xe100];
        expected.extend((0..64).map(|n| n << 20 | 0x123));
        assert_eq!(triggers, expected);
        assert!(io.trace.ends_with(&[
            Write(0x400208, 0),
            Wait(Idle::Graphics),
            Write(FE_GO_IDLE_TIMEOUT, PROD_TIMEOUT),
            Write(FE_GO_IDLE_TIMEOUT, PROD_TIMEOUT),
            Wait(Idle::Graphics),
            Write(0x40448c, 0x9876),
            Write(0x404488, 0x8080_c397),
            Wait(Idle::Graphics)
        ]));
        for fails_restore in [false, true] {
            let mut io = Mock {
                fail_wait: Some(Idle::FrontEnd),
                fail_write: fails_restore.then_some((0x400208, 0)),
                ..Default::default()
            };
            let e = load_golden(
                &mut io,
                &topology(),
                Stepping::Later,
                &net,
                &buffers(),
                gate,
            )
            .unwrap_err();
            assert_eq!(
                e,
                Error {
                    cause: Cause::Wait(Idle::FrontEnd),
                    cleanup_failed: fails_restore
                }
            );
            assert!(io.trace.ends_with(&[
                Wait(Idle::FrontEnd),
                Write(0x400208, 0),
                Write(FE_GO_IDLE_TIMEOUT, PROD_TIMEOUT),
                Write(FE_GO_IDLE_TIMEOUT, PROD_TIMEOUT)
            ]));
        }
        for bytes in [fixture(0x409000, 0x123), fixture(0x404080, 1 << 20)] {
            let net = Netlist::parse(&bytes).unwrap();
            let mut io = Mock::default();
            assert!(matches!(
                load_golden(
                    &mut io,
                    &topology(),
                    Stepping::Later,
                    &net,
                    &buffers(),
                    gate
                ),
                Err(Error {
                    cause: Cause::Table(_),
                    ..
                })
            ));
            assert!(io.trace.is_empty());
        }
    }

    #[test]
    fn device_programs_reporting_and_stops_on_error() {
        let bytes = fixture(0x404080, 0x123);
        let net = Netlist::parse(&bytes).unwrap();
        let mut io = Mock::default();
        enable_reporting(&mut io).unwrap();
        assert_eq!(io.trace.len(), 17);
        assert_eq!(io.trace[11..13], [Event::Write(0x419eb4, u32::MAX); 2]);
        enable_exceptions(&mut io).unwrap();
        assert_eq!(io.regs[&0x400138], 0x010001bf);
        io.trace.clear();
        io.regs.insert(0x419a3c, 0x275c);
        io.regs.insert(0x400088, 0x0800_1234);
        load_device(&mut io, &topology(), Stepping::Later, &net).unwrap();
        assert_eq!(io.regs[&0x419a3c], 0x2748);
        assert_eq!(io.regs[&0x400088], 0x1234);
        assert_eq!(
            io.trace
                .iter()
                .filter(|e| **e == Event::Wait(Idle::Graphics))
                .count(),
            4
        );
        assert!(
            !io.trace
                .iter()
                .any(|e| matches!(e, Event::Write(0x400200, _)))
        );
        io.trace.clear();
        io.fail_write = Some((0x40a200, 15));
        let err = load_device(&mut io, &topology(), Stepping::Later, &net).unwrap_err();
        assert_eq!(err.cause, Cause::Write(0x40a200));
        assert!(
            io.trace
                .ends_with(&[Event::Write(0x40a200, 15), Event::Write(0x404154, 0x1800)])
        );
    }

    #[test]
    #[ignore = "requires R32.6.1 NETD_img.bin under KERUBA_GV11B_NETLIST_TEST_DIR"]
    fn stock_device_and_golden_page_inventory() {
        let dir = std::env::var_os("KERUBA_GV11B_NETLIST_TEST_DIR").unwrap();
        let bytes = std::fs::read(
            std::path::PathBuf::from(dir).join(super::super::netlist::PRODUCTION_FILENAME),
        )
        .unwrap();
        let net = Netlist::parse(&bytes).unwrap();
        let mut io = Mock::default();
        prepare(&mut io, &topology()).unwrap();
        enable_reporting(&mut io).unwrap();
        enable_exceptions(&mut io).unwrap();
        load_device(&mut io, &topology(), Stepping::T194A01, &net).unwrap();
        load_golden(
            &mut io,
            &topology(),
            Stepping::T194A01,
            &net,
            &buffers(),
            |_| true,
        )
        .unwrap();
        let reads: BTreeSet<_> = io
            .trace
            .iter()
            .filter_map(|e| {
                if let Event::Read(a) = e {
                    Some(a & !0xfff)
                } else {
                    None
                }
            })
            .collect();
        let writes: BTreeSet<_> = io
            .trace
            .iter()
            .filter_map(|e| {
                if let Event::Write(a, _) = e {
                    Some(a & !0xfff)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            reads,
            BTreeSet::from([
                0x100000, 0x400000, 0x405000, 0x406000, 0x408000, 0x418000, 0x419000, 0x41b000,
                0x503000
            ])
        );
        assert_eq!(
            writes,
            BTreeSet::from([
                0x400000, 0x404000, 0x405000, 0x406000, 0x407000, 0x408000, 0x409000, 0x40a000,
                0x418000, 0x419000, 0x41a000, 0x41b000, 0x481000, 0x500000, 0x503000, 0x504000,
                0x505000
            ])
        );
        let waits = |kind| io.trace.iter().filter(|e| **e == Event::Wait(kind)).count();
        assert_eq!(waits(Idle::FrontEnd), 959 + 21 * 64);
        assert_eq!(waits(Idle::Graphics), 4 + 5 + 6);
    }
}
