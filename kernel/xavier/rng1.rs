//! Tegra194 RNG1 random-byte provider. The boot CPU serializes clients.
//! The hardware mutex protects each short transaction against firmware.
//! Never print sample registers or return bytes from a failed transaction.
use super::{
    bpmp::{self, Channel, Io},
    storage_map::rng1::{BASE, CLOCK},
};

const COMMAND: usize = BASE + 0xf00;
const MODE: usize = BASE + 0xf04;
const SMODE: usize = BASE + 0xf08;
const STATUS: usize = BASE + 0xf0c;
const ENABLE: usize = BASE + 0xf10;
const EVENTS: usize = BASE + 0xf14;
const ALARMS: usize = BASE + 0xf18;
const DATA: usize = BASE + 0xf24;
const IRQ_ENABLE: usize = BASE + 0xfc0;
const IRQ_STATUS: usize = BASE + 0xfc4;
const WATCHDOG: usize = BASE + 0xfd0;
const ACTION: usize = BASE + 0xfd4;
const MUTEX: usize = BASE + 0xfd8;

const BUSY: u32 = 1 << 31;
const SECURE: u32 = 1 << 6;
const PENDING: u32 = 1 << 8;
const DONE: u32 = 1 << 4;
const NOISE_READY: u32 = 1 << 2;
const CLEARED: u32 = 1;
const LIMIT_US: u32 = 2000;
const BATCH: usize = 128;

#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Noise = 1,
    Create = 3,
    Renew = 4,
    Generate = 6,
    Advance = 7,
    Zeroize = 15,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Clock(bpmp::Error),
    Gated {
        enabled: bool,
        before: u64,
        requested: u64,
        rate: u64,
    },
    Mutex,
    Busy,
    Alarm,
    Stale,
    Event(Command),
    Pending(Command),
    Ack(Command),
    Sample,
    Stopped,
}

fn wait(hw: &mut impl Io, reg: usize, mask: u32, expected: u32) -> bool {
    for _ in 0..LIMIT_US {
        if hw.read(reg) & mask == expected {
            return true;
        }
        hw.delay_us(1);
    }
    false
}

fn healthy(hw: &mut impl Io) -> Result<(), Error> {
    (hw.read(ALARMS) == 0).then_some(()).ok_or(Error::Alarm)
}

fn idle(hw: &mut impl Io) -> Result<(), Error> {
    if !wait(hw, STATUS, BUSY, 0) {
        return Err(Error::Busy);
    }
    let stale = hw.read(EVENTS);
    if stale != 0 {
        hw.write(EVENTS, stale);
        hw.barrier();
    }
    if hw.read(EVENTS) != 0 {
        return Err(Error::Stale);
    }
    Ok(())
}

fn command(hw: &mut impl Io, cmd: Command) -> Result<(), Error> {
    let event = match cmd {
        Command::Zeroize => CLEARED,
        Command::Noise if hw.read(STATUS) & SECURE == 0 => DONE | NOISE_READY,
        _ => DONE,
    };
    hw.write(COMMAND, cmd as u32);
    hw.barrier();
    if !wait(hw, EVENTS, !0, event) {
        return Err(Error::Event(cmd));
    }
    if !wait(hw, IRQ_STATUS, PENDING, PENDING) {
        return Err(Error::Pending(cmd));
    }
    hw.write(EVENTS, event);
    hw.barrier();
    if hw.read(IRQ_STATUS) & PENDING != 0 || hw.read(EVENTS) != 0 {
        return Err(Error::Ack(cmd));
    }
    healthy(hw)
}

#[derive(Default)]
pub struct Generator {
    previous: [u32; 4],
    stopped: bool,
}

impl Generator {
    pub fn start(hw: &mut impl Io) -> Result<(Self, u64), Error> {
        let mut fw = Channel::open(hw).map_err(Error::Clock)?;
        let before = fw.rate(hw, CLOCK).map_err(Error::Clock)?;
        let requested = if before == 0 {
            fw.rng1_minimum_rate(hw).map_err(Error::Clock)?
        } else {
            before
        };
        fw.enable_rng1(hw).map_err(Error::Clock)?;
        let enabled = fw.clock_enabled(hw, CLOCK).map_err(Error::Clock)?;
        let rate = fw.rate(hw, CLOCK).map_err(Error::Clock)?;
        if !enabled || requested == 0 || rate == 0 {
            return Err(Error::Gated {
                enabled,
                before,
                requested,
                rate,
            });
        }
        let mut source = Self::default();
        // Discard the first two blocks. Check the complete command cycle
        // before offering this source to the personality.
        source.fill(hw, &mut [0; 32])?;
        Ok((source, rate))
    }

    pub fn fill(&mut self, hw: &mut impl Io, out: &mut [u8]) -> Result<(), Error> {
        for part in out.chunks_mut(BATCH) {
            let result = if self.stopped {
                Err(Error::Stopped)
            } else if !wait(hw, MUTEX, !0, 1) {
                Err(Error::Mutex)
            } else {
                hw.barrier();
                let result = self.owned(hw, part);
                hw.barrier();
                hw.write(MUTEX, 1);
                hw.barrier();
                result
            };
            if let Err(error) = result {
                out.fill(0);
                self.stop();
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn stop(&mut self) {
        self.stopped = true;
        self.previous = [0; 4];
    }

    fn owned(&mut self, hw: &mut impl Io, part: &mut [u8]) -> Result<(), Error> {
        hw.write(WATCHDOG, 0x60_0000);
        hw.write(ACTION, 2);
        idle(hw)?;
        healthy(hw)?;
        // Use the hardware noise source. R32 requires the secure mode
        // write twice. Events are polled here, with no GIC unmask.
        hw.write(SMODE, 2);
        hw.write(SMODE, 2);
        hw.write(MODE, 1);
        let enable = hw.read(ENABLE);
        let irq = hw.read(IRQ_ENABLE);
        hw.write(IRQ_ENABLE, !0);
        hw.write(ENABLE, !0);
        hw.barrier();
        let result = self.generate(hw, part);
        // Even on failure try to clear the transient state, but never
        // issue a new command while a timed-out one is still running.
        let clear = idle(hw).and_then(|()| command(hw, Command::Zeroize));
        hw.write(ENABLE, enable);
        hw.write(IRQ_ENABLE, irq);
        result.and(clear)
    }

    fn generate(&mut self, hw: &mut impl Io, part: &mut [u8]) -> Result<(), Error> {
        for (i, chunk) in part.chunks_mut(16).enumerate() {
            command(hw, Command::Noise)?;
            command(
                hw,
                if i == 0 {
                    Command::Create
                } else {
                    Command::Renew
                },
            )?;
            command(hw, Command::Generate)?;
            let words = core::array::from_fn(|j| hw.read(DATA + 4 * j));
            command(hw, Command::Advance)?;
            if words == self.previous || words == [0; 4] || words == [!0; 4] {
                return Err(Error::Sample);
            }
            self.previous = words;
            for (bytes, word) in chunk.chunks_mut(4).zip(words) {
                bytes.copy_from_slice(&word.to_le_bytes()[..bytes.len()]);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "rng1_tests.rs"]
mod tests;
