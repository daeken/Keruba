//! Post-start GV11B FECS methods for a single serialized GR owner.
//!
//! Register and method IDs are from NVIDIA's R32.6.1 GV11B register definitions.
//! The mailbox protocol follows its GK20A common GR driver, used by the GV11B HAL.
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/include/nvgpu/hw/gv11b/hw_gr_gv11b.h
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gk20a/gr_gk20a.c

const METHOD_DATA: usize = 0x409500;
const METHOD_PUSH: usize = 0x409504;
const MAILBOX0: usize = 0x409800;
const MAILBOX1: usize = 0x409804;
const CLEAR_MAILBOX0: usize = 0x409840;
const POLL_US: u32 = 5;
const SIDE_BAND_PENDING: u32 = u32::MAX;

/// Offsets are relative to the GPU register aperture. The caller owns FECS
/// for the duration of the session, with GR powered and its firmware running.
pub trait Registers {
    fn read(&mut self, offset: usize) -> u32;
    fn write(&mut self, offset: usize, value: u32);
    /// Orders register traffic and shared memory against the GPU.
    fn barrier(&mut self);
    fn delay_us(&mut self, us: u32);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    Startup,
    Watchdog,
    GoldenSize,
    ZcullSize,
    PmSize,
    PreemptionSize,
    Bind,
    SaveGolden,
    StopSwitch,
    StartSwitch,
}

impl Command {
    fn method(self) -> u32 {
        match self {
            Self::Startup => unreachable!("startup is a mailbox handshake"),
            Self::Watchdog => 0x21,
            Self::GoldenSize => 0x10,
            Self::ZcullSize => 0x16,
            Self::PmSize => 0x25,
            Self::PreemptionSize => 0x1a,
            Self::Bind => 0x03,
            Self::SaveGolden => 0x09,
            Self::StopSwitch => 0x38,
            Self::StartSwitch => 0x39,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidRamin,
    Unavailable { command: Command },
    Rejected { command: Command, status: u32 },
    Timeout { command: Command, last: u32 },
    Faulted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContextSizes {
    pub golden_bytes: u32,
    pub zcull_bytes: u32,
    pub pm_bytes: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContextSwitch {
    Stop,
    Start,
}

#[derive(Clone, Copy)]
enum Reply {
    Startup,
    Size,
    Mask { pass: u32, fail: u32 },
    SideBand,
}

impl Reply {
    fn mailbox(self) -> usize {
        match self {
            Self::SideBand => MAILBOX1,
            _ => MAILBOX0,
        }
    }

    fn observe(self, command: Command, value: u32) -> Result<bool, Error> {
        if value == u32::MAX && !matches!(self, Self::SideBand) {
            return Err(Error::Unavailable { command });
        }

        let (pass, fail) = match self {
            Self::Startup => (value == 1, false),
            Self::Size => (value != 0, false),
            Self::Mask { pass, fail } => (value & pass != 0, value & fail != 0),
            Self::SideBand => (value == 1, value == 2),
        };
        if fail {
            return Err(Error::Rejected {
                command,
                status: value,
            });
        }
        Ok(pass)
    }
}

/// Owns one mailbox session. After a command times out or the interface becomes
/// unavailable, normally reinitialize GR before opening a new session.
pub struct Fecs<'a, R> {
    io: &'a mut R,
    timeout_us: u32,
    faulted: bool,
}

impl<'a, R: Registers> Fecs<'a, R> {
    /// Each wait has an independent delay budget and samples at time zero.
    pub fn new(io: &'a mut R, timeout_us: u32) -> Self {
        Self {
            io,
            timeout_us,
            faulted: false,
        }
    }

    /// Observe the one-time startup handshake before issuing any method.
    /// A caller handed an already initialized mailbox can proceed to methods.
    pub fn wait_ready(&mut self) -> Result<(), Error> {
        self.check()?;
        self.poll(Command::Startup, Reply::Startup).map(|_| ())
    }

    /// R32 GV11B sets the graphics controller watchdog before querying sizes.
    pub fn set_watchdog(&mut self) -> Result<(), Error> {
        self.submit(Command::Watchdog, 0x7fff_ffff, Reply::Startup)
            .map(|_| ())
    }

    pub fn query_sizes(&mut self) -> Result<ContextSizes, Error> {
        Ok(ContextSizes {
            golden_bytes: self.submit(Command::GoldenSize, 0, Reply::Size)?,
            zcull_bytes: self.submit(Command::ZcullSize, 0, Reply::Size)?,
            pm_bytes: self.submit(Command::PmSize, 0, Reply::Size)?,
        })
    }

    pub fn query_preemption_size(&mut self) -> Result<u32, Error> {
        self.submit(Command::PreemptionSize, 0, Reply::Size)
    }

    /// Bind a prepared, GPU-visible channel instance block in coherent sysmem.
    /// The DMA address is that of RAMIN in the GPU system-memory aperture.
    pub fn bind_channel(&mut self, ramin_dma: u64) -> Result<(), Error> {
        let data = coherent_pointer(ramin_dma)?;
        let reply = Reply::Mask {
            pass: 0x10,
            fail: 0x20,
        };
        self.submit(Command::Bind, data, reply).map(|_| ())
    }

    /// Save the prepared channel to its current WFI context image. The caller
    /// installs the temporary golden image VA before this method, then restores
    /// the channel context VA and synchronizes device memory for CPU access.
    pub fn save_golden(&mut self, ramin_dma: u64) -> Result<(), Error> {
        let data = coherent_pointer(ramin_dma)?;
        let reply = Reply::Mask { pass: 1, fail: 2 };
        self.submit(Command::SaveGolden, data, reply).map(|_| ())
    }

    /// Use within an externally coordinated context-switch pause. Keep engine
    /// level power gating disabled from before Stop until Start completes.
    pub fn set_context_switch(&mut self, action: ContextSwitch) -> Result<(), Error> {
        let command = match action {
            ContextSwitch::Stop => Command::StopSwitch,
            ContextSwitch::Start => Command::StartSwitch,
        };
        self.submit(command, SIDE_BAND_PENDING, Reply::SideBand)
            .map(|_| ())
    }

    fn check(&self) -> Result<(), Error> {
        if self.faulted {
            return Err(Error::Faulted);
        }
        Ok(())
    }

    fn submit(&mut self, command: Command, data: u32, reply: Reply) -> Result<u32, Error> {
        self.check()?;
        if matches!(reply, Reply::SideBand) {
            self.io.write(MAILBOX1, SIDE_BAND_PENDING);
        }
        let clear = match reply {
            Reply::Mask { pass, fail } => pass | fail,
            _ => u32::MAX,
        };
        self.io.write(CLEAR_MAILBOX0, clear);
        self.io.write(METHOD_DATA, data);
        self.io.barrier();
        self.io.write(METHOD_PUSH, command.method());
        self.io.barrier();

        let result = self.poll(command, reply);
        if matches!(
            result,
            Err(Error::Timeout { .. } | Error::Unavailable { .. })
        ) {
            self.faulted = true;
        }
        result
    }

    fn poll(&mut self, command: Command, reply: Reply) -> Result<u32, Error> {
        let mut remaining = self.timeout_us;
        loop {
            let value = self.io.read(reply.mailbox());
            match reply.observe(command, value) {
                Ok(true) => {
                    self.io.barrier();
                    return Ok(value);
                }
                Ok(false) => {}
                Err(error) => return Err(error),
            }

            let delay = remaining.min(POLL_US);
            if delay == 0 {
                return Err(Error::Timeout {
                    command,
                    last: value,
                });
            }
            self.io.delay_us(delay);
            remaining -= delay;
        }
    }
}

fn coherent_pointer(dma: u64) -> Result<u32, Error> {
    if dma == 0 || dma & 0xfff != 0 || dma >= 1 << 40 {
        return Err(Error::InvalidRamin);
    }
    // Valid bit, coherent system-memory target, and a 28-bit 4 KiB page number.
    Ok(0xa000_0000 | (dma >> 12) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Debug, Eq, PartialEq)]
    enum Event {
        Read(usize),
        Write(usize, u32),
        Barrier,
        Delay(u32),
    }

    struct Mock {
        replies: VecDeque<(usize, u32)>,
        events: Vec<Event>,
    }

    impl Mock {
        fn new(replies: &[(usize, u32)]) -> Self {
            Self {
                replies: replies.iter().copied().collect(),
                events: Vec::new(),
            }
        }

        fn writes(&self) -> Vec<(usize, u32)> {
            self.events
                .iter()
                .filter_map(|entry| match entry {
                    Event::Write(offset, value) => Some((*offset, *value)),
                    _ => None,
                })
                .collect()
        }
    }

    impl Registers for Mock {
        fn read(&mut self, offset: usize) -> u32 {
            self.events.push(Event::Read(offset));
            let (expected, value) = self.replies.pop_front().expect("unexpected register read");
            assert_eq!(offset, expected);
            value
        }

        fn write(&mut self, offset: usize, value: u32) {
            self.events.push(Event::Write(offset, value));
        }

        fn barrier(&mut self) {
            self.events.push(Event::Barrier);
        }

        fn delay_us(&mut self, us: u32) {
            self.events.push(Event::Delay(us));
        }
    }

    #[test]
    fn startup_waits_for_exact_handshake_at_deadline() {
        let mut hw = Mock::new(&[(MAILBOX0, 0), (MAILBOX0, 3), (MAILBOX0, 1)]);
        assert_eq!(Fecs::new(&mut hw, 7).wait_ready(), Ok(()));
        assert_eq!(
            hw.events,
            [
                Event::Read(MAILBOX0),
                Event::Delay(5),
                Event::Read(MAILBOX0),
                Event::Delay(2),
                Event::Read(MAILBOX0),
                Event::Barrier,
            ]
        );
    }

    #[test]
    fn watchdog_waits_for_exact_pass_after_a_fresh_clear() {
        let mut hw = Mock::new(&[(MAILBOX0, 2), (MAILBOX0, 1)]);
        assert_eq!(Fecs::new(&mut hw, 5).set_watchdog(), Ok(()));
        assert_eq!(
            hw.writes(),
            [
                (CLEAR_MAILBOX0, !0),
                (METHOD_DATA, 0x7fff_ffff),
                (METHOD_PUSH, 0x21)
            ]
        );
        assert!(hw.replies.is_empty());
    }

    #[test]
    fn sizes_use_distinct_methods_and_return_firmware_bytes() {
        let mut hw = Mock::new(&[
            (MAILBOX0, 0),
            (MAILBOX0, 0x32000),
            (MAILBOX0, 0x1d00),
            (MAILBOX0, 0x800),
            (MAILBOX0, 0x6610),
        ]);
        let mut fecs = Fecs::new(&mut hw, 5);
        assert_eq!(
            fecs.query_sizes(),
            Ok(ContextSizes {
                golden_bytes: 0x32000,
                zcull_bytes: 0x1d00,
                pm_bytes: 0x800,
            })
        );
        assert_eq!(fecs.query_preemption_size(), Ok(0x6610));
        assert_eq!(
            hw.writes(),
            [0x10, 0x16, 0x25, 0x1a]
                .map(|method| [
                    (CLEAR_MAILBOX0, u32::MAX),
                    (METHOD_DATA, 0),
                    (METHOD_PUSH, method),
                ])
                .concat()
        );
        assert!(hw.replies.is_empty());
    }

    #[test]
    fn bind_and_save_use_coherent_dma_pointer_and_owned_status_bits() {
        let ramin = 0xab_cdef_1000;
        let mut hw = Mock::new(&[(MAILBOX0, 1), (MAILBOX0, 0x11), (MAILBOX0, 0x81)]);
        let mut fecs = Fecs::new(&mut hw, 5);
        assert_eq!(fecs.bind_channel(ramin), Ok(()));
        assert_eq!(fecs.save_golden(ramin), Ok(()));
        assert_eq!(
            hw.events,
            [
                Event::Write(CLEAR_MAILBOX0, 0x30),
                Event::Write(METHOD_DATA, 0xaabc_def1),
                Event::Barrier,
                Event::Write(METHOD_PUSH, 3),
                Event::Barrier,
                Event::Read(MAILBOX0),
                Event::Delay(5),
                Event::Read(MAILBOX0),
                Event::Barrier,
                Event::Write(CLEAR_MAILBOX0, 3),
                Event::Write(METHOD_DATA, 0xaabc_def1),
                Event::Barrier,
                Event::Write(METHOD_PUSH, 9),
                Event::Barrier,
                Event::Read(MAILBOX0),
                Event::Barrier,
            ]
        );
    }

    #[test]
    fn rejects_unaligned_empty_and_out_of_range_ramin() {
        let mut hw = Mock::new(&[]);
        let mut fecs = Fecs::new(&mut hw, 0);
        for dma in [0, 0x1001, 1 << 40, u64::MAX] {
            assert_eq!(fecs.bind_channel(dma), Err(Error::InvalidRamin));
            assert_eq!(fecs.save_golden(dma), Err(Error::InvalidRamin));
        }
        assert!(hw.events.is_empty());
        assert_eq!(coherent_pointer((1 << 40) - 4096), Ok(0xafff_ffff));
    }

    #[test]
    fn switch_commands_wait_on_mailbox_one_where_all_ones_is_pending() {
        let mut hw = Mock::new(&[(MAILBOX1, u32::MAX), (MAILBOX1, 1), (MAILBOX1, 2)]);
        let mut fecs = Fecs::new(&mut hw, 5);
        assert_eq!(fecs.set_context_switch(ContextSwitch::Stop), Ok(()));
        assert_eq!(
            fecs.set_context_switch(ContextSwitch::Start),
            Err(Error::Rejected {
                command: Command::StartSwitch,
                status: 2,
            })
        );
        assert_eq!(
            hw.writes(),
            [0x38, 0x39]
                .map(|method| [
                    (MAILBOX1, u32::MAX),
                    (CLEAR_MAILBOX0, u32::MAX),
                    (METHOD_DATA, u32::MAX),
                    (METHOD_PUSH, method),
                ])
                .concat()
        );
    }

    #[test]
    fn failure_bit_wins_over_success_bit() {
        let mut hw = Mock::new(&[(MAILBOX0, 0x30), (MAILBOX0, 3)]);
        let mut fecs = Fecs::new(&mut hw, 0);
        assert_eq!(
            fecs.bind_channel(4096),
            Err(Error::Rejected {
                command: Command::Bind,
                status: 0x30,
            })
        );
        assert_eq!(
            fecs.save_golden(4096),
            Err(Error::Rejected {
                command: Command::SaveGolden,
                status: 3,
            })
        );
    }

    #[test]
    fn timeout_stops_later_commands_that_could_consume_a_late_reply() {
        let mut hw = Mock::new(&[(MAILBOX0, 0), (MAILBOX0, 0), (MAILBOX0, 1)]);
        let mut fecs = Fecs::new(&mut hw, 6);
        assert_eq!(
            fecs.bind_channel(4096),
            Err(Error::Timeout {
                command: Command::Bind,
                last: 1,
            })
        );
        assert_eq!(fecs.query_sizes(), Err(Error::Faulted));
        assert_eq!(
            hw.events[5..],
            [
                Event::Read(MAILBOX0),
                Event::Delay(5),
                Event::Read(MAILBOX0),
                Event::Delay(1),
                Event::Read(MAILBOX0),
            ]
        );
    }

    #[test]
    fn all_ones_on_mailbox_zero_never_completes_a_command() {
        let mut hw = Mock::new(&[(MAILBOX0, u32::MAX)]);
        let mut fecs = Fecs::new(&mut hw, 5);
        assert_eq!(
            fecs.query_sizes(),
            Err(Error::Unavailable {
                command: Command::GoldenSize,
            })
        );
        assert_eq!(fecs.bind_channel(4096), Err(Error::Faulted));
        assert_eq!(hw.events.last(), Some(&Event::Read(MAILBOX0)));
    }
}
