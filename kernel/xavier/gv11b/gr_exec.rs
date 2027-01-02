//! Serialized trusted submissions on GR (CHID 1) or CE2 (CHID 0), VEID 0.
//! Each batch occupies 1..127 descriptors out of the 128-slot ring. Its
//! last descriptor points to a private HOST WFI release (see `gr_push`).
//! Only one batch may be outstanding, so the kernel can reuse one command
//! segment and one coherent report word after confirmed completion.
//!
//! The caller owns the runlist, pins storage and all submitted mappings,
//! publishes VM changes and handles teardown. This code does not inspect
//! user method streams. The issuer must prevent access to kernel storage
//! by other clients, including writes by the submitted commands.

use super::{Io, channel, fifo, gr_image, gr_push, hub};
use core::ptr::addr_of_mut;

pub use fifo::gr::Events;

const RING: usize = channel::GPFIFO_ENTRIES;
const _: () = assert!(RING == 128);
pub const MAX_USER_PUSHES: usize = RING - 2;
const POLL_US: u32 = 10;
const POLLS: u32 = super::gr_channel::XAVIER_WATCHDOG_MS * 1000 / POLL_US;

// A client can shorten the inactivity interval or disable its own
// watchdog. The device-wide dispatcher bound remains independent. Count
// only completed delays, so an interval cannot expire early.
#[derive(Clone, Copy, Default)]
pub struct SubmitOptions {
    pub stalled_ms: Option<u32>,
    pub disable_dump: bool,
    pub signal: Option<gr_push::Signal>,
}

impl SubmitOptions {
    fn stalled(self, idle_polls: u32) -> bool {
        self.stalled_ms.is_some_and(|ms| {
            idle_polls != 0 && u64::from(idle_polls) * u64::from(POLL_US) >= u64::from(ms) * 1000
        })
    }
}

type Result<T> = core::result::Result<T, Error>;
type Log<'a> = dyn FnMut(&'static str, [u32; 4]) + 'a;

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    State,
    Count,
    Entry,
    TokenExhausted,
    Progress([u32; 3]),
    Timeout([u32; 3]),
    Fault,
    Queue(fifo::Error),
    Sync(hub::Error),
    Packet(gr_push::Error),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    Ready,
    Active,
    NeedsStop,
    Retired,
}

#[must_use = "retire the queue and synchronize before releasing its backing"]
pub struct Stream {
    queue: fifo::gr::Queue,
    copy: Option<fifo::Queue>,
    state: State,
    index: usize,
    serial: u32,
    multiplier: u32,
    command_va: u64,
    report_va: u64,
    events: Events,
}

impl Stream {
    pub fn new(p: &gr_image::Prepared, seed: u32) -> Result<Self> {
        gr_push::kernel_entry(p.layout.command_va, gr_push::MAX_TAIL_BYTES)
            .map_err(Error::Packet)?;
        gr_push::completion(p.layout.fence_va, 0).map_err(Error::Packet)?;
        Ok(Self {
            queue: fifo::gr::Queue::new(p.ramin, p.runlist).map_err(Error::Queue)?,
            state: State::Ready,
            copy: None,
            index: 0,
            serial: 0,
            // Odd multiplication permutes 32-bit integers and preserves zero.
            // Refuse overflow of serial rather than reuse a token.
            multiplier: seed | 1,
            command_va: p.layout.command_va,
            report_va: p.layout.fence_va,
            events: Events::default(),
        })
    }

    /// # Safety
    /// The caller exclusively owns the shared runlist registers and CHID/TSG
    /// 1. The installed context, page tables, USERD/report and RAMIN/runlist
    /// identified in new() are published and pinned. FECS CURRENT_CTX is
    /// released. USERD/report must be zero before first bind. When rebinding
    /// after a clean stop, preserve the saved channel and all progress words.
    /// Retain backing on error until safe retirement.
    pub unsafe fn bind(
        &mut self,
        hw: &mut impl Io,
        mut log: impl FnMut(&'static str, [u32; 4]),
    ) -> Result<()> {
        if self.state != State::Ready || self.copy.is_some() {
            return Err(Error::State);
        }
        self.state = State::NeedsStop;
        if let Err(error) = self.queue.bind(hw) {
            // A preflight rejection never acquired hardware ownership.
            if !self.queue.retains_backing() {
                self.state = State::Retired;
            }
            return Err(Error::Queue(error));
        }
        self.check_faults(hw, &mut log, false)?;
        self.state = State::Active;
        Ok(())
    }

    /// Lend CHID 0 to a single synchronous client batch. The saved RAMFC,
    /// method page, tail and GET/PUT progress are private to this lane.
    /// A failed batch leaves the current CE2 queue with the power owner
    /// for terminal stop. The inactive GR queue must never retire CHID 0.
    ///
    /// # Safety
    /// The caller paused GR and pins this low DMA lane, its VM and all
    /// allocations through success or power-off. No console issue may
    /// overlap this call. The requirements of issue() also apply here.
    pub(super) unsafe fn issue_copy(
        &mut self,
        hw: &mut impl Io,
        session: &mut super::Session,
        storage: *mut gr_image::Storage,
        entries: &[[u32; 2]],
        options: SubmitOptions,
        log: impl FnMut(&'static str, [u32; 4]),
    ) -> Result<u32> {
        if self.state != State::Ready {
            return Err(Error::State);
        }
        let copy = match self.copy {
            Some(queue) => queue,
            None if self.serial == 0 => {
                // SAFETY: no outstanding DMA on this fresh lane.
                let queue = unsafe { (*storage).select_copy(storage.addr() as u64) }
                    .map_err(|_| Error::State)?;
                self.copy = Some(queue);
                queue
            }
            None => return Err(Error::State),
        };
        self.state = State::Retired;
        let ce = &mut session.active.stream;
        let console = ce.exchange(hw, copy)?;
        self.state = State::Active;
        // SAFETY: the CE2 binding just installed names this exact lane.
        let issued = unsafe { self.issue(hw, storage, entries, options, log) };
        self.state = State::Retired;
        let token = issued?;
        ce.exchange(hw, console)?;
        self.state = State::Ready;
        Ok(token)
    }

    /// # Safety
    /// `storage` points to the exact pinned coherent Storage used by new and
    /// bind, with no Rust references to GPU-accessible bytes. The caller
    /// serializes all submit/bind/stop calls and VM updates. The entry slice
    /// is CPU-owned. Each entry comes from exec_entry, addresses a published, readable pushbuffer and
    /// may execute only trusted commands. Keep every mapping and dependency
    /// pinned through completion or successful retirement on error.
    pub unsafe fn issue(
        &mut self,
        hw: &mut impl Io,
        storage: *mut gr_image::Storage,
        entries: &[[u32; 2]],
        options: SubmitOptions,
        mut log: impl FnMut(&'static str, [u32; 4]),
    ) -> Result<u32> {
        if self.state != State::Active {
            return Err(Error::State);
        }
        self.state = State::NeedsStop;
        if entries.len() > MAX_USER_PUSHES {
            return Err(Error::Count);
        }
        if !entries.iter().all(|&entry| valid_entry(entry)) {
            return Err(Error::Entry);
        }
        let next_serial = self.serial.checked_add(1).ok_or(Error::TokenExhausted)?;
        let token = next_serial.wrapping_mul(self.multiplier);
        let previous = self.serial.wrapping_mul(self.multiplier);
        let next = (self.index + entries.len() + 1) % RING;
        let tail =
            gr_push::Tail::new(self.report_va, token, options.signal).map_err(Error::Packet)?;
        let tail_entry =
            gr_push::kernel_entry(self.command_va, core::mem::size_of_val(tail.words()) as u32)
                .map_err(Error::Packet)?;

        // SAFETY: Derive only raw pointers from the bound allocation. The GPU
        // owns GET and report after publication; the sole CPU writer owns PUT.
        let (ring, command, report, get, put) = unsafe {
            let userd = addr_of_mut!((*storage).userd).cast::<u32>();
            (
                addr_of_mut!((*storage).memory.gpfifo).cast::<u32>(),
                addr_of_mut!((*storage).memory.command).cast::<u32>(),
                addr_of_mut!((*storage).memory.fence).cast::<u32>(),
                userd.add(channel::USERD_GP_GET),
                userd.add(channel::USERD_GP_PUT),
            )
        };
        let sample = || unsafe {
            [
                get.read_volatile(),
                put.read_volatile(),
                report.read_volatile(),
            ]
            .map(u32::from_le)
        };
        hw.barrier();
        let before = sample();
        if before != [self.index as u32, self.index as u32, previous] {
            return Err(Error::Progress(before));
        }
        self.check_faults(hw, &mut log, false)?;
        // SAFETY: At an empty ring the following <=127 descriptors are free.
        // The preceding WFI report and GET agree before we reuse the tail.
        unsafe {
            for (i, &word) in tail.words().iter().enumerate() {
                command.add(i).write_volatile(word);
            }
            for (i, &[lo, hi]) in entries
                .iter()
                .chain(core::iter::once(&tail_entry))
                .enumerate()
            {
                let slot = 2 * ((self.index + i) % RING);
                ring.add(slot).write_volatile(lo);
                ring.add(slot + 1).write_volatile(hi);
            }
            hw.barrier();
            put.write_volatile((next as u32).to_le());
        }
        hw.barrier();
        if let Some(copy) = self.copy {
            copy.check_copy(hw).map_err(Error::Queue)?;
            copy.ring(hw);
        } else {
            self.queue.ring(hw).map_err(Error::Queue)?;
        }
        hw.barrier();
        let mut events = Events::default();
        let mut last = before;
        let mut progress = 0;
        for poll in 0..=POLLS {
            let current = sample();
            if current[0] != last[0] {
                progress = poll;
            }
            last = current;
            if observed(self.index, next, previous, token, last)? {
                hw.barrier();
                events.merge(self.check_faults(hw, &mut log, true)?);
                hub::synchronize_graphics(hw).map_err(Error::Sync)?;
                events.merge(self.check_faults(hw, &mut log, true)?);
                self.index = next;
                self.serial = next_serial;
                self.events.merge(events);
                self.state = State::Active;
                return Ok(token);
            }
            if poll % 32 == 0 {
                events.merge(self.check_faults(hw, &mut log, true)?);
            }
            if options.stalled(poll - progress) {
                break;
            }
            if poll != POLLS {
                hw.delay_us(POLL_US);
            }
        }
        if !options.disable_dump {
            log(
                "GR EXEC timeout GET/PUT/report/token",
                [last[0], last[1], last[2], token],
            );
        }
        Err(Error::Timeout(last))
    }

    /// Drain observed notifications from successfully completed, synchronized
    /// submissions. A failed submission never publishes its event bits.
    pub fn take_events(&mut self) -> Events {
        core::mem::take(&mut self.events)
    }

    /// Retire a bound queue or a partial bind. Retry on error with the same
    /// stream and all backing still pinned. A clean stop after healthy work
    /// allows rebind with the same RAMIN/PDB and cursor. A failed stream can
    /// only be retired. Caller serializes shared PFIFO ownership.
    pub fn stop(
        &mut self,
        hw: &mut impl Io,
        mut log: impl FnMut(&'static str, [u32; 4]),
    ) -> Result<()> {
        if matches!(self.state, State::Ready | State::Retired) {
            return Ok(());
        }
        let rebindable = self.state == State::Active;
        self.state = State::NeedsStop;
        if let Err(error) = self.queue.stop(hw) {
            let status = self.queue.snapshot(hw);
            log(
                "GR stop channel/engine/runlist/preempt",
                [
                    status.channel,
                    status.engine_status,
                    status.runlist_status,
                    status.preempt,
                ],
            );
            return Err(Error::Queue(error));
        }
        hub::synchronize_graphics(hw).map_err(Error::Sync)?;
        self.state = if rebindable {
            State::Ready
        } else {
            State::Retired
        };
        Ok(())
    }

    fn check_faults(&self, hw: &mut impl Io, log: &mut Log<'_>, submitted: bool) -> Result<Events> {
        if let Some(copy) = self.copy {
            let s = copy.snapshot(hw);
            if s.fifo_intr != 0
                || s.ce_intr != 0
                || s.channel & (3 << 22) != 0
                || s.engine_status & (1 << 30) != 0
                || s.mmu_fault & 0xc000_0000 != 0
                || s.pbdma.is_none_or(|p| p.intr != [0, 0])
            {
                log(
                    "CE2 EXEC FIFO/CE/channel/engine fault",
                    [s.fifo_intr, s.ce_intr, s.channel, s.engine_status],
                );
                let intr = s.pbdma.map_or([0; 2], |p| p.intr);
                log(
                    "CE2 PBDMA2/MMU/instance",
                    [intr[0], intr[1], s.mmu_fault, s.instance],
                );
                return Err(Error::Fault);
            }
            hub::clean(hw).map_err(Error::Sync)?;
            return Ok(Events::default());
        }
        let s = self.queue.snapshot(hw);
        // GR uses ILLEGAL_METHOD for driver-handled configuration too.
        // Only peel it off during this lane's submission. Leave every
        // other fault fatal before servicing any method or event.
        const METHOD: u32 = 0x10;
        let software = submitted && s.gr_intr & METHOD != 0;
        let mut pending = s;
        if software {
            pending.gr_intr &= !METHOD;
        }
        let Some(events) = pending.events(submitted).filter(|_| {
            s.fifo_intr == 0
                && s.channel & (3 << 22) == 0
                && s.engine_status & (1 << 30) == 0
                && s.mmu_fault & 0xc000_0000 == 0
                && s.pbdma.iter().all(|e| e.intr == [0, 0])
        }) else {
            log(
                "GR EXEC FIFO/GR/channel/engine fault",
                [s.fifo_intr, s.gr_intr, s.channel, s.engine_status],
            );
            if s.gr_nonstall != 0 {
                log("GR EXEC nonstall interrupt", [s.gr_nonstall, 0, 0, 0]);
            }
            log(
                "GR EXEC PBDMA0/PBDMA1 interrupts",
                [
                    s.pbdma[0].intr[0],
                    s.pbdma[0].intr[1],
                    s.pbdma[1].intr[0],
                    s.pbdma[1].intr[1],
                ],
            );
            log(
                "GR EXEC MMU/instance/runlist/preempt",
                [s.mmu_fault, s.instance, s.runlist_status, s.preempt],
            );
            // Save controller reports before withdrawing the failed runlist.
            // R32 hw_gr_gv11b.h and gr_gk20a.c:gk20a_gr_handle_fecs_error.
            // These are read-only observations. Keep the error fatal to the
            // submission and retire DMA before returning any buffer.
            if s.gr_intr != 0 {
                for (label, regs) in [
                    (
                        "GR exception/GPC/class/status",
                        [0x400108, 0x400118, 0x400110, 0x400700],
                    ),
                    (
                        "GR method/lo/hi/MME",
                        [0x400704, 0x400708, 0x40070c, 0x400710],
                    ),
                    // GV11B GR_EXCEPTION.SKED does not identify the failing
                    // check by itself. Sample before teardown, never W1C the
                    // latch or change the checks to make a launch succeed.
                    // R32 hw_gr_gv11b.h: gr_sked_hww_esr{,_en},
                    // gr_pri_sked_activity, gr_pri_gpc0_tpc0_sm_cache_control.
                    (
                        "GR SKED ESR/enable/activity/SM0 cache",
                        [0x407020, 0x407024, 0x407054, 0x50433c],
                    ),
                    (
                        "FECS host/status/current/new",
                        [0x409c18, 0x409400, 0x409b00, 0x409b04],
                    ),
                    (
                        "FECS ctxsw mailboxes 0/1/6/7",
                        [0x409800, 0x409804, 0x409818, 0x40981c],
                    ),
                ] {
                    log(label, regs.map(|addr| hw.read(super::BASE + addr)));
                }
            }
            return Err(Error::Fault);
        };
        hub::clean(hw).map_err(Error::Sync)?;
        if software && self.queue.handle_software(hw).is_err() {
            let addr = hw.read(super::BASE + 0x400704);
            let subchannel = (addr >> 16) & 7;
            let class = if subchannel < 4 {
                hw.read(super::BASE + 0x404200 + subchannel as usize * 4) & 0xffff
            } else {
                0
            };
            log(
                "GR EXEC unhandled class/method/subchannel/interrupt",
                [class, addr & 0x3ffc, subchannel, s.gr_intr],
            );
            return Err(Error::Fault);
        }
        if self.queue.acknowledge_events(hw, events).is_err() {
            log(
                "GR EXEC event instance/current/stall/nonstall",
                [
                    s.instance,
                    hw.read(super::BASE + 0x409b00),
                    s.gr_intr,
                    s.gr_nonstall,
                ],
            );
            return Err(Error::Fault);
        }
        Ok(events)
    }
}

// Re-encoding also rejects privileged, conditional and main-level entries.
// VM ownership and the contents of these pushes are the dispatcher's concern.
fn valid_entry(entry: [u32; 2]) -> bool {
    let [lo, hi] = entry.map(u32::from_le);
    let va = (u64::from(hi & 0xff) << 32) | u64::from(lo);
    let bytes = ((hi >> 10) & 0x1f_ffff) * 4;
    gr_push::exec_entry(va, bytes, hi >> 31) == Ok(entry)
}

fn observed(
    start: usize,
    next: usize,
    previous: u32,
    token: u32,
    sample: [u32; 3],
) -> Result<bool> {
    let [get, put, report] = sample;
    // Intermediate GET values are legal for a batch that spans many entries.
    if get as usize >= RING
        || (get as usize + RING - start) % RING > (next + RING - start) % RING
        || put != next as u32
        || (report != previous && report != token)
    {
        return Err(Error::Progress(sample));
    }
    Ok(get == put && report == token)
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::{BASE, gr_topology};
    use super::*;
    use std::collections::BTreeMap;

    // Model only the queue ownership handshakes, L2 acknowledgements and the
    // two independent DMA writebacks. No commands or device I/O are executed.
    pub(in super::super) struct Mock {
        pub(in super::super) regs: BTreeMap<usize, u32>,
        pub(in super::super) storage: *mut gr_image::Storage,
        pending_report: Option<u32>,
        hold_report: bool,
        report_waits: u32,
        on_release: Vec<(usize, u32)>,
        acknowledged: Vec<(usize, u32)>,
        flushes: usize,
    }

    impl Mock {
        pub(in super::super) fn new(storage: *mut gr_image::Storage) -> Self {
            Self {
                regs: [(0x2390, 1), (0x2394, 1), (0x2398, 2)].into(),
                storage,
                pending_report: None,
                hold_report: false,
                report_waits: 0,
                on_release: Vec::new(),
                acknowledged: Vec::new(),
                flushes: 0,
            }
        }
    }

    impl Io for Mock {
        fn read(&mut self, pa: usize) -> u32 {
            self.regs.get(&(pa - BASE)).copied().unwrap_or(0)
        }
        fn write(&mut self, pa: usize, value: u32) {
            match pa - BASE {
                0x80000c => {
                    self.regs.insert(0x80000c, u32::from(value == 1 << 10));
                }
                0x2274 => {
                    self.regs.insert(0x2280, self.regs[&0x2270]);
                    self.regs.insert(0x2284, value);
                }
                0x2634 => {
                    self.regs.insert(0x2634, 0);
                }
                0x810090 => unsafe {
                    assert_eq!(value, 1);
                    let userd = addr_of_mut!((*self.storage).userd).cast::<u32>();
                    let put = userd.add(channel::USERD_GP_PUT).read_volatile();
                    userd.add(channel::USERD_GP_GET).write_volatile(put);
                    let command = addr_of_mut!((*self.storage).memory.command).cast::<u32>();
                    let signal = command.read_volatile() == 0x20010017u32.to_le();
                    self.pending_report =
                        Some(command.add(if signal { 13 } else { 3 }).read_volatile());
                },
                offset @ (0x400100 | 0x400120) => {
                    *self.regs.entry(offset).or_default() &= !value;
                    self.acknowledged.push((offset, value));
                }
                0x70000 | 0x70010 | 0x70004 => {
                    assert_eq!(value, 1);
                    self.flushes += 1;
                }
                offset => {
                    self.regs.insert(offset, value);
                }
            }
        }
        fn barrier(&mut self) {}
        fn delay_us(&mut self, _: u32) {
            if self.pending_report.is_some() && self.hold_report {
                self.report_waits += 1;
                return;
            }
            if let Some(report) = self.pending_report.take() {
                unsafe {
                    addr_of_mut!((*self.storage).memory.fence)
                        .cast::<u32>()
                        .write_volatile(report);
                }
                self.regs.extend(core::mem::take(&mut self.on_release));
            }
        }
    }

    fn setup(dma: u64) -> (Box<gr_image::Storage>, gr_image::Prepared) {
        let mut bytes = Box::<gr_image::Storage>::new_uninit();
        // SAFETY: Storage is entirely integer arrays. Initialize in place.
        let mut s = unsafe {
            bytes.as_mut_ptr().write_bytes(0, 1);
            bytes.assume_init()
        };
        let top = gr_topology::Topology::from_registers(0x40004, [5, 10], 2).unwrap();
        let p = s.prepare(dma, 0x37d00, &top, 1).unwrap();
        (s, p)
    }

    #[test]
    fn channel_watchdog_checks_progress_without_extending_device_limit() {
        let active = SubmitOptions {
            stalled_ms: Some(2),
            disable_dump: true,
            signal: None,
        };
        assert!(!active.stalled(199));
        assert!(active.stalled(200));
        assert!(!SubmitOptions::default().stalled(POLLS));
        assert!(
            !SubmitOptions {
                stalled_ms: Some(u32::MAX),
                ..active
            }
            .stalled(POLLS)
        );
        let (mut s, p) = setup(0x9000_0000);
        let ptr = &raw mut *s;
        let mut hw = Mock::new(ptr);
        hw.hold_report = true;
        let mut stream = Stream::new(&p, 7).unwrap();
        unsafe {
            stream.bind(&mut hw, |_, _| {}).unwrap();
            assert!(matches!(
                stream.issue(&mut hw, ptr, &[], active, |_, _| panic!("dump disabled")),
                Err(Error::Timeout(_))
            ));
            assert_eq!(hw.report_waits, 200);
            assert_eq!(
                stream.issue(&mut hw, ptr, &[], active, |_, _| {}),
                Err(Error::State)
            );
        }
        stream.stop(&mut hw, |_, _| {}).unwrap();
        assert_eq!(
            unsafe { stream.bind(&mut hw, |_, _| {}) },
            Err(Error::State)
        );
    }

    #[test]
    fn fence_only_submission_emits_one_full_tail_then_returns_to_six_words() {
        let (mut s, p) = setup(0x9000_0000);
        let ptr = &raw mut *s;
        let mut hw = Mock::new(ptr);
        let mut stream = Stream::new(&p, 7).unwrap();
        let with_signal = SubmitOptions {
            signal: Some(gr_push::Signal {
                va: 0x1f_0040_1000,
                wfi: false,
            }),
            ..SubmitOptions::default()
        };
        unsafe {
            stream.bind(&mut hw, |_, _| {}).unwrap();
            assert_eq!(
                stream.issue(&mut hw, ptr, &[], with_signal, |_, _| {}),
                Ok(7)
            );
            let command = addr_of_mut!((*ptr).memory.command).cast::<u32>();
            assert_eq!(command.add(9).read_volatile(), 1u32.to_le());
            assert_eq!(command.add(13).read_volatile(), 7u32.to_le());
            assert_eq!(
                stream.issue(&mut hw, ptr, &[], SubmitOptions::default(), |_, _| {}),
                Ok(14)
            );
        }
        stream.stop(&mut hw, |_, _| {}).unwrap();
        assert_eq!(
            s.memory.gpfifo[..2],
            gr_push::kernel_entry(p.layout.command_va, 64).unwrap()
        );
        assert_eq!(
            s.memory.gpfifo[2..4],
            gr_push::kernel_entry(p.layout.command_va, 24).unwrap()
        );
        assert_eq!(s.userd[channel::USERD_GP_GET], 2u32.to_le());
    }

    #[test]
    fn maximum_batch_wraps_across_stop_rebind_then_completes_empty_batch() {
        let (mut s, p) = setup(0x9000_0000);
        let ptr = &raw mut *s;
        let mut hw = Mock::new(ptr);
        let mut stream = Stream::new(&p, u32::MAX).unwrap();
        let user = gr_push::exec_entry(0x61_0000_0040, 72, gr_push::NO_PREFETCH).unwrap();
        let kernel = gr_push::kernel_entry(p.layout.command_va, gr_push::FENCE_BYTES).unwrap();
        unsafe {
            stream.bind(&mut hw, |_, _| {}).unwrap();
            assert_eq!(
                stream.issue(
                    &mut hw,
                    ptr,
                    &[user; MAX_USER_PUSHES],
                    SubmitOptions::default(),
                    |_, _| {}
                ),
                Ok(u32::MAX)
            );
        }
        assert_eq!(hw.flushes, 4);
        stream.stop(&mut hw, |_, _| {}).unwrap();
        // No model DMA occurs between calls. Use only the original raw
        // pointer here, since the next bind reuses the pinned allocation.
        let ring = unsafe { addr_of_mut!((*ptr).memory.gpfifo).cast::<[u32; 2]>() };
        unsafe {
            assert_eq!(ring.add(125).read_volatile(), user);
            assert_eq!(ring.add(126).read_volatile(), kernel);
            assert_eq!(ring.add(127).read_volatile(), [0, 0]);
            stream.bind(&mut hw, |_, _| {}).unwrap();
            assert_eq!(
                stream.issue(
                    &mut hw,
                    ptr,
                    &[user, user],
                    SubmitOptions::default(),
                    |_, _| {}
                ),
                Ok(u32::MAX - 1)
            );
            assert_eq!(ring.add(127).read_volatile(), user);
            assert_eq!(ring.read_volatile(), user);
            assert_eq!(ring.add(1).read_volatile(), kernel);
            assert_eq!(
                stream.issue(&mut hw, ptr, &[], SubmitOptions::default(), |_, _| {}),
                Ok(u32::MAX - 2)
            );
        }
        stream.stop(&mut hw, |_, _| {}).unwrap();
        assert_eq!(s.userd[channel::USERD_GP_GET], 3u32.to_le());
        assert_eq!(s.userd[channel::USERD_GP_PUT], 3u32.to_le());
        assert_eq!(s.memory.gpfifo[4..6], kernel);
        assert_eq!(s.memory.fence[0], (u32::MAX - 2).to_le());
        assert_eq!(hw.flushes, 4 * 5);
    }

    #[test]
    fn scheduler_fault_reports_status_without_clearing_or_retrying() {
        let (mut s, p) = setup(0x9000_0000);
        let ptr = &raw mut *s;
        let mut hw = Mock::new(ptr);
        let mut stream = Stream::new(&p, 2).unwrap();
        let evidence = [
            (0x407020, 0x82000000),
            (0x407024, 0x02000004),
            (0x407054, 7),
            (0x50433c, 0x1234),
        ];
        hw.on_release
            .extend([(0x400100, 1 << 21), (0x400108, 1 << 8)]);
        hw.on_release.extend(evidence);
        let mut reports = Vec::new();
        unsafe {
            stream.bind(&mut hw, |_, _| {}).unwrap();
            assert_eq!(
                stream.issue(
                    &mut hw,
                    ptr,
                    &[],
                    SubmitOptions::default(),
                    |label, values| {
                        if label == "GR SKED ESR/enable/activity/SM0 cache" {
                            reports.push(values);
                        }
                    }
                ),
                Err(Error::Fault)
            );
            assert_eq!(
                stream.issue(&mut hw, ptr, &[], SubmitOptions::default(), |_, _| {}),
                Err(Error::State)
            );
        }
        assert_eq!(reports, [evidence.map(|(_, value)| value)]);
        for (reg, value) in evidence {
            assert_eq!(hw.regs[&reg], value);
        }
        assert!(hw.acknowledged.is_empty());
        stream.stop(&mut hw, |_, _| {}).unwrap();
    }

    #[test]
    fn interrupt_even_alongside_a_valid_report_poisons_rebind() {
        let (mut s, p) = setup(0x9000_0000);
        let ptr = &raw mut *s;
        let mut hw = Mock::new(ptr);
        let mut stream = Stream::new(&p, 2).unwrap();
        hw.on_release.push((0x400100, 0x10));
        unsafe {
            stream.bind(&mut hw, |_, _| {}).unwrap();
            assert_eq!(
                stream.issue(&mut hw, ptr, &[], SubmitOptions::default(), |_, _| {}),
                Err(Error::Fault)
            );
            assert_eq!(
                stream.issue(&mut hw, ptr, &[], SubmitOptions::default(), |_, _| {}),
                Err(Error::State)
            );
        }
        assert_eq!(hw.flushes, 0);
        stream.stop(&mut hw, |_, _| {}).unwrap();
        hw.regs.remove(&0x400100);
        assert_eq!(
            unsafe { stream.bind(&mut hw, |_, _| {}) },
            Err(Error::State)
        );
    }

    #[test]
    fn two_virtual_queues_preserve_independent_progress_on_one_chid() {
        let (mut a, ap) = setup(0x9000_0000);
        let (mut b, bp) = setup(0x9800_0000);
        let pa = &raw mut *a;
        let pb = &raw mut *b;
        let mut qa = Stream::new(&ap, 11).unwrap();
        let mut qb = Stream::new(&bp, 17).unwrap();
        let mut hw = Mock::new(pa);
        for (first, token) in [(true, 11), (false, 17), (true, 22)] {
            let (queue, addr) = if first { (&mut qa, pa) } else { (&mut qb, pb) };
            hw.storage = addr;
            unsafe {
                queue.bind(&mut hw, |_, _| {}).unwrap();
                assert_eq!(
                    queue.issue(&mut hw, addr, &[], SubmitOptions::default(), |_, _| {}),
                    Ok(token)
                );
            }
            queue.stop(&mut hw, |_, _| {}).unwrap();
        }
        assert_eq!(a.userd[channel::USERD_GP_GET], 2u32.to_le());
        assert_eq!(b.userd[channel::USERD_GP_GET], 1u32.to_le());
        assert_eq!(a.memory.fence[0], 22u32.to_le());
        assert_eq!(b.memory.fence[0], 17u32.to_le());
    }

    #[test]
    fn compute_software_method_is_serviced_alongside_the_owning_gr_notification() {
        let (mut s, p) = setup(0x9000_0000);
        let ptr = &raw mut *s;
        let mut hw = Mock::new(ptr);
        let mut stream = Stream::new(&p, 5).unwrap();
        unsafe { stream.bind(&mut hw, |_, _| {}).unwrap() };
        hw.on_release.extend([
            (0x400100, 0x12),
            (0x409b00, p.instance()),
            (0x400500, 0x10001),
            (0x404204, 0xc3c0),
            (0x400704, 0x1023c),
            (0x400708, 1),
            (0x407024, 0x0200_0004),
        ]);
        assert_eq!(
            unsafe { stream.issue(&mut hw, ptr, &[], SubmitOptions::default(), |_, _| {}) },
            Ok(5)
        );
        assert_eq!(hw.regs[&0x407024], 4);
        assert_eq!(hw.regs[&0x400500], 0x10001);
        assert_eq!(hw.acknowledged, [(0x400100, 0x10), (0x400100, 0x2)]);
        assert_eq!(
            stream.take_events(),
            Events {
                semaphore: true,
                nonstall: false
            }
        );
        stream.stop(&mut hw, |_, _| {}).unwrap();
    }

    #[test]
    fn owned_gr_semaphore_and_nonstall_are_observed_and_consumed_once() {
        let (mut s, p) = setup(0x9000_0000);
        let ptr = &raw mut *s;
        let mut hw = Mock::new(ptr);
        let mut stream = Stream::new(&p, 5).unwrap();
        unsafe { stream.bind(&mut hw, |_, _| {}).unwrap() };
        for (semaphore, nonstall) in [(true, true), (false, true), (true, false), (false, false)] {
            hw.on_release.extend([
                (0x400100, if semaphore { 0x2 } else { 0 }),
                (0x400120, if nonstall { 0x2 } else { 0 }),
                // R32 still attributes the prior context when valid clears.
                (0x409b00, p.instance() & !(1 << 31)),
            ]);
            assert!(
                unsafe { stream.issue(&mut hw, ptr, &[], SubmitOptions::default(), |_, _| {}) }
                    .is_ok()
            );
            assert_eq!(
                stream.take_events(),
                Events {
                    semaphore,
                    nonstall
                }
            );
            assert_eq!(stream.take_events(), Events::default());
            assert_eq!(hw.regs[&0x400100], 0);
            assert_eq!(hw.regs[&0x400120], 0);
        }
        assert_eq!(
            hw.acknowledged,
            [(0x400100, 2), (0x400120, 2), (0x400120, 2), (0x400100, 2)]
        );
        stream.stop(&mut hw, |_, _| {}).unwrap();
    }

    #[test]
    fn unrelated_status_prevents_w1c_even_with_owned_events() {
        for (reg, value) in [(0x400100, 0x12), (0x400120, 0x6), (0x2100, 1), (0x40108, 1)] {
            let (mut s, p) = setup(0x9000_0000);
            let ptr = &raw mut *s;
            let mut hw = Mock::new(ptr);
            let mut stream = Stream::new(&p, 5).unwrap();
            unsafe { stream.bind(&mut hw, |_, _| {}).unwrap() };
            hw.on_release.extend([
                (0x400100, 2),
                (0x400120, 2),
                (0x409b00, p.instance()),
                (reg, value),
            ]);
            assert_eq!(
                unsafe { stream.issue(&mut hw, ptr, &[], SubmitOptions::default(), |_, _| {}) },
                Err(Error::Fault)
            );
            assert_eq!(hw.regs[&reg], value);
            assert!(hw.acknowledged.is_empty());
            assert_eq!(stream.take_events(), Events::default());
        }
    }

    #[test]
    fn foreign_fecs_or_runlist_owner_prevents_event_acknowledgement() {
        for (reg, xor) in [(0x409b00, 1), (0x800008, 1), (0x2280, 1)] {
            let (mut s, p) = setup(0x9001_0000);
            let ptr = &raw mut *s;
            let mut hw = Mock::new(ptr);
            let mut stream = Stream::new(&p, 5).unwrap();
            unsafe { stream.bind(&mut hw, |_, _| {}).unwrap() };
            hw.regs.insert(0x409b00, p.instance());
            hw.on_release
                .extend([(0x400100, 2), (0x400120, 2), (reg, hw.regs[&reg] ^ xor)]);
            assert_eq!(
                unsafe { stream.issue(&mut hw, ptr, &[], SubmitOptions::default(), |_, _| {}) },
                Err(Error::Fault)
            );
            assert_eq!((hw.regs[&0x400100], hw.regs[&0x400120]), (2, 2));
            assert!(hw.acknowledged.is_empty());
            assert_eq!(stream.take_events(), Events::default());
        }
    }

    #[test]
    fn known_event_status_is_never_consumed_before_the_doorbell() {
        for (reg, before_bind) in [(0x400100, true), (0x400120, false)] {
            let (mut s, p) = setup(0x9000_0000);
            let ptr = &raw mut *s;
            let mut hw = Mock::new(ptr);
            let mut stream = Stream::new(&p, 5).unwrap();
            hw.regs.insert(0x409b00, p.instance());
            if before_bind {
                hw.regs.insert(reg, 2);
                assert_eq!(
                    unsafe { stream.bind(&mut hw, |_, _| {}) },
                    Err(Error::Fault)
                );
            } else {
                unsafe { stream.bind(&mut hw, |_, _| {}).unwrap() };
                hw.regs.insert(reg, 2);
                assert_eq!(
                    unsafe { stream.issue(&mut hw, ptr, &[], SubmitOptions::default(), |_, _| {}) },
                    Err(Error::Fault)
                );
            }
            assert_eq!(hw.regs[&reg], 2);
            assert!(hw.acknowledged.is_empty());
            assert_eq!(stream.take_events(), Events::default());
        }
    }

    #[test]
    fn observed_fence_with_failed_writeback_cannot_resume_after_teardown_retry() {
        let (mut s, p) = setup(0x9000_0000);
        let ptr = &raw mut *s;
        let mut hw = Mock::new(ptr);
        let mut stream = Stream::new(&p, 5).unwrap();
        unsafe { stream.bind(&mut hw, |_, _| {}).unwrap() };
        hw.regs.insert(0x70010, 1);
        hw.on_release
            .extend([(0x400100, 2), (0x409b00, p.instance())]);
        let failure = || Err(Error::Sync(hub::Error::Writeback));
        assert_eq!(
            unsafe { stream.issue(&mut hw, ptr, &[], SubmitOptions::default(), |_, _| {}) },
            failure()
        );
        assert_eq!(hw.acknowledged, [(0x400100, 2)]);
        assert_eq!(stream.take_events(), Events::default());
        assert_eq!(
            stream.stop(&mut hw, |_, _| {}),
            Err(Error::Sync(hub::Error::Writeback))
        );
        hw.regs.remove(&0x70010);
        stream.stop(&mut hw, |_, _| {}).unwrap();
        assert_eq!(
            unsafe { stream.bind(&mut hw, |_, _| {}) },
            Err(Error::State)
        );
    }

    #[test]
    fn bounded_batch_and_valid_descriptors_required_before_put() {
        let (mut s, p) = setup(0x9000_0000);
        let ptr = &raw mut *s;
        let mut hw = Mock::new(ptr);
        let user = gr_push::exec_entry(0xffff_fffffc, 4, 0).unwrap();
        assert!(valid_entry(user));
        for bad in [
            [1, user[1]],
            [0, 0],
            [user[0], user[1] | 0x100u32.to_le()],
            gr_push::kernel_entry(0x9000, 4).unwrap(),
        ] {
            assert!(!valid_entry(bad));
        }
        for (entries, error) in [
            (&[user; RING - 1][..], Error::Count),
            (&[[0, 0]][..], Error::Entry),
        ] {
            let mut stream = Stream::new(&p, 0).unwrap();
            unsafe {
                stream.bind(&mut hw, |_, _| {}).unwrap();
                assert_eq!(
                    stream.issue(&mut hw, ptr, entries, SubmitOptions::default(), |_, _| {}),
                    Err(error)
                );
            }
            stream.stop(&mut hw, |_, _| {}).unwrap();
        }
        assert_eq!(s.userd[channel::USERD_GP_PUT], 0);
        assert_eq!(s.memory.command[0], 0);
    }

    #[test]
    fn progress_accepts_intermediate_get_but_requires_final_get_put_and_fresh_release() {
        for get in [126, 127, 0, 1, 2] {
            for report in [51, 53] {
                assert_eq!(
                    observed(126, 2, 51, 53, [get, 2, report]),
                    Ok(get == 2 && report == 53)
                );
            }
        }
        for sample in [
            [125, 2, 51],
            [128, 2, 51],
            [3, 2, 53],
            [2, 1, 53],
            [2, 2, 0],
        ] {
            assert_eq!(
                observed(126, 2, 51, 53, sample),
                Err(Error::Progress(sample))
            );
        }
    }
}
