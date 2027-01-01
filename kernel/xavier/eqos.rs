//! Single-queue, polled Tegra194 EQOS. Device addresses never come from
//! packets or write-back descriptors. The two rings have private buffers.
use super::{
    bpmp::{self, Channel, Io},
    eqos_ring::{self as desc, Words},
    storage_map::ethernet::EQOS,
};
#[path = "eqos/phy.rs"]
mod phy;
pub use phy::Link;

const TX: usize = 16;
const RX: usize = 64;
const STRIDE: usize = 16;
const BUFFER: usize = 2048;
const MAX: usize = 1514;
const TX_RING: usize = 0;
const RX_RING: usize = TX * STRIDE;
const TX_BUFFERS: usize = 4096;
const RX_BUFFERS: usize = TX_BUFFERS + TX * BUFFER;
pub const DMA_BYTES: usize = RX_BUFFERS + RX * BUFFER;
const _: () = assert!(RX_RING + RX * STRIDE <= TX_BUFFERS);

const DMA_MODE: usize = EQOS + 0x1000;
const BUS_MODE: usize = EQOS + 0x1004;
const CH: usize = EQOS + 0x1100;
const TX_CTRL: usize = CH + 4;
const RX_CTRL: usize = CH + 8;
const TX_TAIL: usize = CH + 0x20;
const RX_TAIL: usize = CH + 0x28;
const IRQ: usize = CH + 0x34;
const STATUS: usize = CH + 0x60;
const TX_START: u32 = 16 << 16 | 1;
const RX_START: u32 = 8 << 16 | (BUFFER as u32) << 1 | 1;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Poll {
    CalibrationStart,
    CalibrationEnd,
    DmaReset,
    Mdio,
    Stop,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Firmware(bpmp::Error),
    Timeout(Poll, u32),
    Dma,
    Pin(usize),
    Gpio,
    Version(u32),
    Rate(u16, u64),
    Phy(u32),
    PhyReset,
    Delay(u16),
    NoLink(u16),
    Fifo(u32),
    Address,
}

impl From<bpmp::Error> for Error {
    fn from(error: bpmp::Error) -> Self {
        Self::Firmware(error)
    }
}

/// Coherent DMA storage independent of the registers. Every offset is
/// relative to the start of the single, permanently reserved area.
pub trait Host: Io {
    fn base(&self) -> u64;
    fn load(&mut self, offset: usize) -> u32;
    fn store(&mut self, offset: usize, value: u32);
}

fn change(hw: &mut impl Io, address: usize, clear: u32, set: u32) {
    let v = hw.read(address);
    hw.write(address, (v & !clear) | set);
}

fn wait(
    hw: &mut impl Io,
    addr: usize,
    mask: u32,
    want: u32,
    us: u32,
    stage: Poll,
) -> Result<(), Error> {
    for _ in 0..us {
        let v = hw.read(addr);
        if v & mask == want {
            return Ok(());
        }
        hw.delay_us(1);
    }
    Err(Error::Timeout(stage, hw.read(addr)))
}

#[derive(Default, Debug)]
pub struct Counts {
    pub rx: u64,
    pub tx: u64,
    pub rx_dropped: u64,
    pub tx_errors: u64,
}

pub struct Port<H> {
    hw: H,
    mac: [u8; 6],
    rx: usize,
    tx: usize,
    done: usize,
    active: bool,
    pub counts: Counts,
}

fn validate(base: u64, mac: [u8; 6]) -> Result<(), Error> {
    if base == 0 || base & 4095 != 0 || base > (1u64 << 32) - DMA_BYTES as u64 {
        return Err(Error::Dma);
    }
    if mac == [0; 6] || mac[0] & 1 != 0 {
        return Err(Error::Address);
    }
    Ok(())
}

fn queues(feature: u32) -> Result<(u32, u32), Error> {
    // Each field encodes 128 << n bytes total. Give queue zero up to
    // 4 KiB per direction, in units of 256 bytes minus one.
    let size = |n: u32| {
        if !(4..=11).contains(&n) {
            return Err(Error::Fifo(feature));
        }
        Ok(((128u32 << n).min(4096) / 256) - 1)
    };
    Ok((size((feature >> 6) & 31)?, size(feature & 31)?))
}

impl<H: Host> Port<H> {
    pub fn open(mut hw: H, mac: [u8; 6]) -> Result<(Self, Link), Error> {
        validate(hw.base(), mac)?;
        if hw.read(0x03c0_0380) & 0xffff != 0x8228 {
            return Err(Error::Firmware(bpmp::Error::Doorbell));
        }
        let mut fw = Channel::open(&mut hw)?;
        let link = phy::start(&mut hw, &mut fw)?;
        let mut port = Self {
            hw,
            mac,
            rx: 0,
            tx: 0,
            done: 0,
            active: false,
            counts: Counts::default(),
        };
        port.start(link)?;
        Ok((port, link))
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn publish(&mut self, offset: usize, words: Words) {
        for (i, v) in words.into_iter().enumerate() {
            self.hw.store(offset + 4 * i, v);
        }
        self.hw.barrier();
        self.hw.store(offset + 12, words[3] | desc::OWN);
    }

    fn post(&mut self, n: usize) {
        let addr = self.hw.base() + (RX_BUFFERS + n * BUFFER) as u64;
        self.publish(
            RX_RING + n * STRIDE,
            desc::rx_words(addr, BUFFER).expect("fixed RX"),
        );
    }

    fn start(&mut self, link: Link) -> Result<(), Error> {
        let (tx_size, rx_size) = queues(self.hw.read(EQOS + 0x120))?;
        let base = self.hw.base() as u32;
        // Single-buffer descriptors, no interrupts, offloads or split headers.
        self.hw.write(IRQ, 0);
        self.hw.write(EQOS + 0xb4, 0);
        self.hw.write(EQOS + 8, 0); // station address and broadcasts only
        self.hw.write(
            EQOS + 0x300,
            (1 << 31) | u16::from_le_bytes([self.mac[4], self.mac[5]]) as u32,
        );
        self.hw.write(
            EQOS + 0x304,
            u32::from_le_bytes(self.mac[..4].try_into().unwrap()),
        );
        self.hw.write(EQOS + 0xa0, 2); // DCB mode, only RX queue zero
        self.hw.write(EQOS + 0xa4, 1 << 20); // multicast/broadcast to RX queue zero
        self.hw.write(EQOS + 0xc30, 0); // fixed channel zero
        self.hw.write(EQOS + 0xd00, tx_size << 16 | 1 << 3 | 1 << 1); // enabled, store-and-forward
        self.hw.write(EQOS + 0xd18, 1);
        self.hw.write(EQOS + 0xd30, rx_size << 20 | 1 << 5);
        self.hw.write(BUS_MODE, 2 << 16 | 1 << 12 | 0x0e); // 3 reads / 1 write, aligned bursts
        self.hw.write(CH, 0);
        for word in (0..TX * STRIDE).step_by(4) {
            self.hw.store(TX_RING + word, 0);
        }
        for n in 0..RX {
            self.post(n);
        }
        self.hw.barrier();
        self.hw.write(CH + 0x10, 0);
        self.hw.write(CH + 0x14, base + TX_RING as u32);
        self.hw.write(CH + 0x18, 0);
        self.hw.write(CH + 0x1c, base + RX_RING as u32);
        self.hw.write(CH + 0x2c, TX as u32 - 1);
        self.hw.write(CH + 0x30, RX as u32 - 1);
        self.hw.write(TX_TAIL, base + TX_RING as u32);
        self.hw
            .write(RX_TAIL, base + (RX_RING + RX * STRIDE) as u32);
        let speed = match link.speed {
            1000 => 0,
            100 => (1 << 15) | (1 << 14),
            _ => 1 << 15,
        };
        self.hw.barrier();
        self.hw.write(TX_CTRL, TX_START);
        self.hw.write(RX_CTRL, RX_START);
        // Full duplex, TX and RX enabled. Keep ACS and CST clear (FCS present).
        self.hw.write(EQOS, speed | 1 << 13 | 3);
        self.hw.barrier();
        self.active = true;
        Ok(())
    }

    fn reclaim(&mut self) {
        while self.done != self.tx {
            let off = TX_RING + self.done * STRIDE;
            let Some(result) = desc::tx_completion(self.hw.load(off + 12)) else {
                break;
            };
            self.hw.barrier();
            if result.is_err() {
                self.counts.tx_errors += 1;
            } else {
                self.counts.tx += 1;
            }
            self.done = (self.done + 1) % TX;
        }
    }

    pub fn can_transmit(&mut self) -> bool {
        if !self.active {
            return false;
        }
        self.reclaim();
        // Keep one slot free: head == tail always means empty.
        (self.tx + 1) % TX != self.done
    }

    pub fn transmit(&mut self, data: &[u8]) -> bool {
        if !(14..=MAX).contains(&data.len()) || !self.can_transmit() {
            return false;
        }
        let buf = TX_BUFFERS + self.tx * BUFFER;
        for (i, bytes) in data.chunks(4).enumerate() {
            let mut word = [0u8; 4];
            word[..bytes.len()].copy_from_slice(bytes);
            self.hw.store(buf + 4 * i, u32::from_le_bytes(word));
        }
        let addr = self.hw.base() + buf as u64;
        let words = desc::tx_words(addr, data.len()).expect("admitted TX");
        self.publish(TX_RING + self.tx * STRIDE, words);
        self.hw.barrier();
        self.tx = (self.tx + 1) % TX;
        self.hw.write(
            TX_TAIL,
            self.hw.base() as u32 + (TX_RING + self.tx * STRIDE) as u32,
        );
        true
    }

    pub fn receive(&mut self, out: &mut [u8]) -> Option<usize> {
        if !self.active {
            return None;
        }
        let n = self.rx;
        let status = self.hw.load(RX_RING + n * STRIDE + 12);
        let result = desc::rx_completion(status, BUFFER)?;
        self.hw.barrier();
        let frame = result.ok().filter(|f| f.len <= MAX && f.len <= out.len());
        if let Some(f) = frame {
            let buf = RX_BUFFERS + n * BUFFER;
            for (i, chunk) in out[..f.len].chunks_mut(4).enumerate() {
                let word = self.hw.load(buf + 4 * i).to_le_bytes();
                chunk.copy_from_slice(&word[..chunk.len()]);
            }
            self.counts.rx += 1;
        } else {
            self.counts.rx_dropped += 1;
        }
        self.post(n);
        self.hw.barrier();
        self.rx = (n + 1) % RX;
        self.hw.write(
            RX_TAIL,
            self.hw.base() as u32 + (RX_RING + self.rx * STRIDE) as u32,
        );
        frame.map(|f| f.len)
    }

    pub fn status(&mut self) -> u32 {
        self.hw.read(STATUS)
    }

    pub fn stop(&mut self) -> Result<(), Error> {
        if !self.active {
            return Ok(());
        }
        for _ in 0..10_000 {
            self.reclaim();
            if self.done == self.tx {
                break;
            }
            self.hw.delay_us(2);
        }
        self.active = false;
        change(&mut self.hw, TX_CTRL, 1, 0);
        change(&mut self.hw, EQOS, 3, 0);
        change(&mut self.hw, RX_CTRL, 1, 0);
        self.hw.barrier();
        self.hw.write(DMA_MODE, 1);
        wait(&mut self.hw, DMA_MODE, 1, 0, 100_000, Poll::Stop)
    }
}

#[cfg(test)]
#[path = "eqos/tests.rs"]
mod tests;
