//! LP64 Linux uinput and evdev for keys, relative axes and LEDs.
//!
//! The dispatcher owns permissions, user copies, blocking waits, devtmpfs
//! publication and final OFD close. Serialize peek/copyout/consume.
//! References: Linux include/uapi/linux/{input,input-event-codes,uinput}.h
//! and drivers/input/{evdev.c,misc/uinput.c}.
extern crate alloc;

use alloc::{collections::VecDeque, vec::Vec};
use core::fmt;

mod ioctl;
pub use ioctl::IoctlLayout;
pub(crate) use ioctl::{UCREATE, UDESTROY};
#[cfg(test)]
mod tests;

pub const MAX_DEVICES: usize = 8;
pub const EVENT_BYTES: usize = 24;
pub const BUS_VIRTUAL: u16 = 6;
pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const EV_REL: u16 = 2;
pub const EV_LED: u16 = 17;
pub const SYN_REPORT: u16 = 0;
pub const SYN_DROPPED: u16 = 3;

const QUEUE: usize = 128;
const EAGAIN: i32 = 11;
const ENOMEM: i32 = 12;
const EBUSY: i32 = 16;
const ENODEV: i32 = 19;
const EINVAL: i32 = 22;
const IN: u32 = 0x001 | 0x040;
const OUT: u32 = 0x004 | 0x100;
const DEAD: u32 = 0x008 | 0x010;

#[derive(Clone, Copy)]
pub enum Bitmap {
    Events,
    Properties,
    Codes(u16),
}

#[derive(Clone)]
pub struct Metadata {
    /// Linux input_id in bus, vendor, product, version order.
    pub id: [u16; 4],
    /// inputN sysname. The independent eventN index can be reused.
    pub input_number: usize,
    name: [u8; 80],
    events: u64,
    props: u64,
    keys: [u64; 12],
    rel: u64,
    leds: u64,
}

impl Metadata {
    fn empty() -> Self {
        Self {
            id: [0; 4],
            input_number: 0,
            name: [0; 80],
            events: 1,
            props: 0,
            keys: [0; 12],
            rel: 0,
            leds: 0,
        }
    }

    pub fn name(&self) -> &[u8] {
        &self.name[..self
            .name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.name.len())]
    }

    pub fn bitmap(&self, kind: Bitmap) -> &[u64] {
        match kind {
            Bitmap::Properties => core::slice::from_ref(&self.props),
            Bitmap::Events => core::slice::from_ref(&self.events),
            Bitmap::Codes(EV_KEY) => &self.keys,
            Bitmap::Codes(EV_REL) => core::slice::from_ref(&self.rel),
            Bitmap::Codes(EV_LED) => core::slice::from_ref(&self.leds),
            _ => &[],
        }
    }

    /// Linux input class attributes use high LP64 words first, lowercase hex.
    pub fn write_bitmap(&self, kind: Bitmap, out: &mut impl fmt::Write) -> fmt::Result {
        let words = self.bitmap(kind);
        if let Some(top) = words.iter().rposition(|&v| v != 0) {
            write!(out, "{:x}", words[top])?;
            for word in words[..top].iter().rev() {
                write!(out, " {word:x}")?;
            }
            out.write_char('\n')
        } else {
            out.write_str("0\n")
        }
    }

    fn supports(&self, kind: u16, code: u16) -> bool {
        let n = usize::from(code);
        self.bitmap(Bitmap::Codes(kind))
            .get(n / 64)
            .is_some_and(|w| w & (1 << (n % 64)) != 0)
    }
}

#[derive(Clone, Copy)]
struct Value {
    kind: u16,
    code: u16,
    value: i32,
}

impl Value {
    fn syn(code: u16) -> Self {
        Self {
            kind: EV_SYN,
            code,
            value: 0,
        }
    }

    fn parse(bytes: &[u8]) -> Self {
        Self {
            kind: u16::from_ne_bytes(bytes[16..18].try_into().unwrap()),
            code: u16::from_ne_bytes(bytes[18..20].try_into().unwrap()),
            value: i32::from_ne_bytes(bytes[20..24].try_into().unwrap()),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Time {
    mono: u64,
    real: u64,
}

#[derive(Clone, Copy)]
struct Sample {
    time: u64,
    event: Value,
}

impl Sample {
    fn write(self, dst: &mut [u8]) {
        dst[..8].copy_from_slice(&(self.time / 1_000_000_000).to_ne_bytes());
        dst[8..16].copy_from_slice(&(self.time % 1_000_000_000 / 1000).to_ne_bytes());
        dst[16..18].copy_from_slice(&self.event.kind.to_ne_bytes());
        dst[18..20].copy_from_slice(&self.event.code.to_ne_bytes());
        dst[20..24].copy_from_slice(&self.event.value.to_ne_bytes());
    }
}

fn fifo() -> Result<VecDeque<Sample>, i32> {
    let mut queue = VecDeque::new();
    queue.try_reserve_exact(QUEUE).map_err(|_| ENOMEM)?;
    Ok(queue)
}

struct Reader {
    ofd: usize,
    index: Option<usize>,
    clock: i32,
    queue: VecDeque<Sample>,
}

impl Reader {
    fn frame(&mut self, values: &[Value], lost: bool, time: Time) {
        let stamp = if self.clock == 0 {
            time.real
        } else {
            time.mono
        };
        let lost = lost || self.queue.len() + values.len() + 1 > QUEUE;
        if lost {
            self.queue.clear();
            self.queue.push_back(Sample {
                event: Value::syn(SYN_DROPPED),
                time: stamp,
            });
        } else {
            for &event in values {
                self.queue.push_back(Sample { event, time: stamp });
            }
        }
        self.queue.push_back(Sample {
            event: Value::syn(SYN_REPORT),
            time: stamp,
        });
    }

    fn disconnect(&mut self) {
        self.index = None;
        self.queue.clear();
    }
}

struct Device {
    index: usize,
    meta: Metadata,
    pressed: [u64; 12],
    lit: u64,
    grabbed: Option<usize>,
    pending: Vec<Value>,
    overflow: bool,
}

impl Device {
    fn push(&mut self, event: Value) {
        if self.pending.len() < QUEUE - 1 {
            self.pending.push(event);
        } else {
            self.overflow = true;
        }
    }

    fn update(&mut self, event: Value) -> bool {
        if !self.meta.supports(event.kind, event.code) {
            return false;
        }
        let code = usize::from(event.code);
        let bit = 1 << (code % 64);
        let state = match event.kind {
            EV_REL => return event.value != 0,
            EV_KEY if event.value == 2 => return true, // Repeat leaves the key state unchanged.
            EV_KEY => &mut self.pressed[code / 64],
            EV_LED => &mut self.lit,
            _ => return false,
        };
        if !matches!(event.value, 0 | 1) || (*state & bit != 0) == (event.value != 0) {
            return false;
        }
        *state ^= bit;
        true
    }
}

struct Control {
    ofd: usize,
    setup: Metadata,
    device: Option<Device>,
    feedback: VecDeque<Sample>,
}

pub struct Hub {
    controls: Vec<Control>,
    readers: Vec<Reader>,
    next_input: usize,
    time: Time,
}

impl Hub {
    pub const fn new() -> Self {
        Self {
            controls: Vec::new(),
            readers: Vec::new(),
            next_input: 0,
            time: Time { mono: 0, real: 0 },
        }
    }

    fn control(&self, ofd: usize) -> Option<usize> {
        self.controls.iter().position(|c| c.ofd == ofd)
    }

    fn reader(&self, ofd: usize) -> Option<usize> {
        self.readers.iter().position(|r| r.ofd == ofd)
    }

    fn owner(&self, index: usize) -> Option<usize> {
        self.controls
            .iter()
            .position(|c| c.device.as_ref().is_some_and(|d| d.index == index))
    }

    pub(crate) fn idle(&self) -> bool {
        self.controls.is_empty() && self.readers.is_empty()
    }

    pub fn contains(&self, ofd: usize) -> bool {
        self.is_control(ofd) || self.reader(ofd).is_some()
    }
    pub fn is_control(&self, ofd: usize) -> bool {
        self.control(ofd).is_some()
    }

    pub fn index(&self, ofd: usize) -> Option<usize> {
        if let Some(c) = self.control(ofd) {
            return self.controls[c].device.as_ref().map(|d| d.index);
        }
        self.readers[self.reader(ofd)?].index
    }

    pub fn metadata(&self, index: usize) -> Option<&Metadata> {
        Some(&self.controls[self.owner(index)?].device.as_ref()?.meta)
    }

    pub fn open_control(&mut self, ofd: usize) -> Result<(), i32> {
        if self.contains(ofd) {
            return Err(EBUSY);
        }
        self.controls.try_reserve(1).map_err(|_| ENOMEM)?;
        self.controls.push(Control {
            ofd,
            setup: Metadata::empty(),
            device: None,
            feedback: fifo()?,
        });
        Ok(())
    }

    pub fn open_event(&mut self, ofd: usize, index: usize) -> Result<(), i32> {
        if self.contains(ofd) {
            return Err(EBUSY);
        }
        if self.owner(index).is_none() {
            return Err(ENODEV);
        }
        self.readers.try_reserve(1).map_err(|_| ENOMEM)?;
        self.readers.push(Reader {
            ofd,
            index: Some(index),
            clock: 0,
            queue: fifo()?,
        });
        Ok(())
    }

    fn create(&mut self, c: usize) -> Result<(), i32> {
        if self.controls[c].device.is_some() {
            return Err(EBUSY);
        }
        let mut meta = self.controls[c].setup.clone();
        if meta.name().is_empty() {
            return Err(EINVAL);
        }
        let index = (0..MAX_DEVICES)
            .find(|&i| self.owner(i).is_none())
            .ok_or(28)?;
        let mut pending = Vec::new();
        pending.try_reserve_exact(QUEUE - 1).map_err(|_| ENOMEM)?;
        meta.input_number = self.next_input;
        self.next_input = self.next_input.checked_add(1).ok_or(75)?;
        // Linux reserves KEY_RESERVED (zero) and cleanses unused type maps.
        meta.keys[0] &= !1;
        if meta.events & (1 << EV_KEY) == 0 {
            meta.keys.fill(0);
        }
        if meta.events & (1 << EV_REL) == 0 {
            meta.rel = 0;
        }
        if meta.events & (1 << EV_LED) == 0 {
            meta.leds = 0;
        }
        self.controls[c].device = Some(Device {
            index,
            meta,
            pressed: [0; 12],
            lit: 0,
            grabbed: None,
            pending,
            overflow: false,
        });
        Ok(())
    }

    /// Roll back publication while retaining the control OFD's setup for retry.
    pub fn undo_create(&mut self, ofd: usize) {
        if let Some(c) = self.control(ofd)
            && let Some(dev) = self.controls[c].device.take()
        {
            self.controls[c].feedback.clear();
            for r in &mut self.readers {
                if r.index == Some(dev.index) {
                    r.disconnect();
                }
            }
        }
    }

    fn revoke_reader(&mut self, r: usize) {
        let ofd = self.readers[r].ofd;
        if let Some(c) = self.readers[r].index.and_then(|i| self.owner(i))
            && let Some(d) = &mut self.controls[c].device
            && d.grabbed == Some(ofd)
        {
            d.grabbed = None;
        }
        self.readers[r].disconnect();
    }

    pub fn close(&mut self, ofd: usize) {
        if let Some(c) = self.control(ofd) {
            self.undo_create(ofd);
            self.controls.swap_remove(c);
        } else if let Some(r) = self.reader(ofd) {
            self.revoke_reader(r);
            self.readers.swap_remove(r);
        }
    }

    pub fn poll(&self, ofd: usize) -> u32 {
        match self.queue(ofd) {
            Ok(q) => OUT | if q.is_empty() { 0 } else { IN },
            Err(ENODEV) => DEAD,
            Err(_) => 0x020, // POLLNVAL
        }
    }

    fn queue(&self, ofd: usize) -> Result<&VecDeque<Sample>, i32> {
        if let Some(c) = self.control(ofd) {
            return Ok(&self.controls[c].feedback);
        }
        let r = &self.readers[self.reader(ofd).ok_or(9)?];
        r.index.ok_or(ENODEV)?;
        Ok(&r.queue)
    }

    pub fn peek(&self, ofd: usize, out: &mut [u8]) -> Result<usize, i32> {
        let queue = self.queue(ofd)?;
        if out.is_empty() {
            return Ok(0);
        }
        if out.len() < EVENT_BYTES {
            return Err(EINVAL);
        }
        if queue.is_empty() {
            return Err(EAGAIN);
        }
        let n = queue.len().min(out.len() / EVENT_BYTES);
        for (sample, dst) in queue.iter().zip(out.chunks_exact_mut(EVENT_BYTES)) {
            sample.write(dst);
        }
        Ok(n * EVENT_BYTES)
    }

    pub fn consume(&mut self, ofd: usize, bytes: usize) -> Result<(), i32> {
        if !bytes.is_multiple_of(EVENT_BYTES) || bytes / EVENT_BYTES > self.queue(ofd)?.len() {
            return Err(EINVAL);
        }
        let q = if let Some(c) = self.control(ofd) {
            &mut self.controls[c].feedback
        } else {
            let r = self.reader(ofd).ok_or(9)?;
            &mut self.readers[r].queue
        };
        q.drain(..bytes / EVENT_BYTES);
        Ok(())
    }

    /// The dispatcher supplies the kernel event timestamps. User timeval
    /// fields are ignored. A partial trailing record remains unconsumed.
    pub fn write(
        &mut self,
        ofd: usize,
        bytes: &[u8],
        mono_ns: u64,
        real_ns: u64,
    ) -> Result<usize, i32> {
        let index = self
            .index(ofd)
            .ok_or_else(|| if self.contains(ofd) { ENODEV } else { 9 })?;
        if !bytes.is_empty() && bytes.len() < EVENT_BYTES {
            return Err(EINVAL);
        }
        let c = self.owner(index).ok_or(ENODEV)?;
        let control = &mut self.controls[c];
        let dev = control.device.as_mut().ok_or(ENODEV)?;
        self.time = Time {
            mono: mono_ns,
            real: real_ns,
        };
        for record in bytes.chunks_exact(EVENT_BYTES) {
            let event = Value::parse(record);
            if event.kind == EV_SYN && event.code == SYN_REPORT {
                if !dev.pending.is_empty() || dev.overflow {
                    for r in &mut self.readers {
                        if r.index == Some(index) && dev.grabbed.is_none_or(|g| g == r.ofd) {
                            r.frame(&dev.pending, dev.overflow, self.time);
                        }
                    }
                    dev.pending.clear();
                    dev.overflow = false;
                }
            } else if dev.update(event) {
                dev.push(event);
                if event.kind == EV_LED {
                    if control.feedback.len() == QUEUE {
                        control.feedback.pop_front();
                    }
                    control.feedback.push_back(Sample {
                        time: mono_ns,
                        event,
                    });
                }
            }
        }
        Ok(bytes.len() / EVENT_BYTES * EVENT_BYTES)
    }
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}
