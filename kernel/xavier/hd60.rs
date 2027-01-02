//! Elgato HD60 Pro (YUAN MZ0380), one polled HDMI input.
//!
//! BAR0 is a mailbox, BAR5 controls delivery. Only the first page of
//! each BAR is mapped. The card boots its own firmware from flash.
//! See the hardware notes in README.md for the wire format and sources.

#[path = "hd60/receiver.rs"]
mod receiver;
pub use receiver::Mode;
#[path = "hd60/preview.rs"]
mod preview;
pub use preview::Format;
#[path = "hd60/window.rs"]
pub mod window;
pub use window::{DMA_BYTES, SLOT_BYTES, SLOTS};

const BELL: usize = 0;
const REQUEST: usize = 4;
const DATA: usize = 8;
const REPLY: usize = 0x2c;
const EVENTS: usize = 0x30;
const VIDEO: usize = 0x40;
const COMPLETED: u32 = 1 << 11;
const READY: u32 = 0xdddd_dddd;
const SUCCESS: u32 = 0xaaaa_aaaa;

/// Unique owner of a pair of MMIO pages. Offsets are in bytes.
pub trait Bus {
    fn read(&mut self, offset: usize) -> u32;
    fn write(&mut self, offset: usize, value: u32);
    fn controller(&mut self, offset: usize) -> u32;
    fn configure(&mut self, offset: usize, value: u32);
    fn barrier(&mut self);
    fn delay_us(&mut self, us: u32);
    fn trace(&mut self, label: &'static str, a: u32, b: u32, c: u32);
}

/// The host owns the root bridge too. No mastering before all ring
/// addresses have been checked and all buffer commands completed.
pub trait Dma: Bus {
    fn master(&mut self, enabled: bool) -> bool;
    /// Release channel zero only. Adjacent bytes belong to other channels.
    fn request_preview(&mut self);
}

// Only runtime commands used by this driver. In particular, there is
// no interface for downloading firmware or for arbitrary user requests.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Command {
    Hello = 1,
    PreviewBuffers = 2,
    AudioBuffers = 3,
    Start = 6,
    Stop = 7,
    Version = 10,
    Gpio = 0x15,
    Direction = 0x17,
    Read = 0x1a,
    Write = 0x1b,
    VideoInput = 0x29,
    AudioInput = 0x2a,
    Preview = 0x31,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Address,
    Offline,
    Protocol,
    Timeout(u8, u32),
    Version(u32, u32),
    Receiver(u8),
    Signal(u8),
    NoFrame(u32),
    Slot(u8),
    Master,
}

type Result<T> = core::result::Result<T, Error>;

pub struct Card<'a, B> {
    bus: &'a mut B,
    bank: Option<u8>,
    preview: Option<u8>,
    events: u32,
}

impl<'a, B: Bus> Card<'a, B> {
    /// Each operation drains its events. Only the platform that retains
    /// the initialized bus can resume this command interface.
    pub fn resume(bus: &'a mut B) -> Self {
        Self {
            bus,
            bank: None,
            preview: None,
            events: 0,
        }
    }

    /// The notification addresses refer to the PCI bus, not the address
    /// of the CPU's outbound translation aperture.
    pub fn connect(bus: &'a mut B, bar: usize) -> Result<Self> {
        if bar == 0 || bar & 0xfff != 0 || bar > u32::MAX as usize - 0x5f {
            return Err(Error::Address);
        }
        let bar = bar as u32;
        let mut card = Self::resume(bus);
        card.bus.delay_us(256_000);
        card.acknowledge();
        for attempt in 1..=32 {
            card.bus.configure(0x30, bar + 4);
            card.bus.configure(0x38, bar + 0x5f);
            card.bus.barrier();
            let ready = match card.transact(Command::Hello, &[], 500) {
                Err(Error::Timeout(..)) if attempt < 32 => continue,
                other => other?,
            };
            let route = card.bus.controller(0x40);
            card.bus.trace("handshake", attempt, ready, route);
            // The first version reply after a slot power cycle can already
            // contain 1.11 while its status is still 0xbbbbbbbb. Wait for
            // the final stamp before sending any peripheral commands.
            for step in 0..12 {
                let status = card.transact(Command::Version, &[0, 0], 500)?;
                card.bus.delay_us(100_000);
                let major = card.bus.read(DATA);
                let minor = card.bus.read(DATA + 4);
                let settled = card.bus.read(REPLY);
                if status != settled {
                    card.bus.trace("version reply", step, status, settled);
                }
                card.bus.trace("firmware", major, minor, settled);
                if settled == SUCCESS {
                    if major != 1 || minor != 11 {
                        return Err(Error::Version(major, minor));
                    }
                    return Ok(card);
                }
            }
            return Err(Error::Timeout(Command::Version as u8, card.bus.read(REPLY)));
        }
        Err(Error::Offline)
    }

    fn acknowledge(&mut self) {
        self.bus.configure(0xdc, 2);
        self.bus.write(EVENTS, 0);
        self.bus.barrier();
        self.bus.write(BELL, 1 << 10);
        self.bus.barrier();
    }

    fn poll(&mut self) -> Result<u32> {
        let bits = self.bus.read(EVENTS);
        if bits == u32::MAX {
            return Err(Error::Offline);
        }
        if bits != 0 {
            self.bus.barrier();
            self.events |= bits;
            // Once acknowledged, both the event and its payload can
            // change. Retain the first completion even during START.
            if bits & 1 != 0 && self.preview.is_none() {
                self.preview = Some((self.bus.read(VIDEO) & 15) as u8);
            }
            self.acknowledge();
        }
        Ok(bits)
    }

    fn transact(&mut self, op: Command, words: &[u32], ms: u32) -> Result<u32> {
        if words.len() > 10 {
            return Err(Error::Protocol);
        }
        // Drain any trailing event from the previous reply before reusing
        // its mailbox. In particular it must not complete a new command.
        self.poll()?;
        self.bus.write(REPLY, 0);
        self.bus.write(REQUEST, op as u32);
        for (i, &val) in words.iter().enumerate() {
            self.bus.write(DATA + i * 4, val);
        }
        self.bus.barrier();
        self.bus.write(BELL, 1 << 11);
        self.bus.barrier();
        let mut response = 0;
        for _ in 0..ms {
            self.bus.delay_us(1000);
            let event = self.poll()?;
            response = self.bus.read(REPLY);
            // Argument ten aliases the reply register. Even if that address
            // looks like a successful reply, only the event can complete it.
            let stamped = words.len() < 10
                && response != u32::MAX
                && (response == SUCCESS
                    || (response & 1 != 0 && (response != READY || op == Command::Hello)));
            if event & COMPLETED != 0 || stamped {
                self.bus.delay_us(250);
                if event & COMPLETED == 0 {
                    for _ in 0..8 {
                        if self.poll()? & COMPLETED != 0 {
                            break;
                        }
                        self.bus.delay_us(400);
                    }
                }
                return Ok(self.bus.read(REPLY));
            }
        }
        if op != Command::Hello {
            self.bus.trace("timeout", op as u32, response, ms);
        }
        Err(Error::Timeout(op as u8, response))
    }
}

#[cfg(test)]
#[path = "hd60/tests.rs"]
mod tests;
