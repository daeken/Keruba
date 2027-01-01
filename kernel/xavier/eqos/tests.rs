use super::*;
use std::collections::BTreeMap;

const MAC: [u8; 6] = [2, 1, 2, 3, 4, 5];
const BASE: u64 = 0x8120_0000;
const FRAME: u32 = (1 << 29) | (1 << 28);

struct Memory {
    words: Vec<u32>,
    registers: BTreeMap<usize, u32>,
    barrier: bool,
    stuck: bool,
}
impl Memory {
    fn new() -> Self {
        Self {
            words: vec![0; DMA_BYTES / 4],
            registers: BTreeMap::from([(EQOS + 0x120, 5 << 6 | 5)]),
            barrier: false,
            stuck: false,
        }
    }
}
impl Io for Memory {
    fn read(&mut self, reg: usize) -> u32 {
        *self.registers.get(&reg).unwrap_or(&0)
    }
    fn write(&mut self, reg: usize, v: u32) {
        if matches!(reg, TX_TAIL | RX_TAIL) {
            assert!(self.barrier);
        }
        self.registers
            .insert(reg, if reg == DMA_MODE && !self.stuck { 0 } else { v });
    }
    fn barrier(&mut self) {
        self.barrier = true;
    }
    fn delay_us(&mut self, _us: u32) {}
}
impl Host for Memory {
    fn base(&self) -> u64 {
        BASE
    }
    fn load(&mut self, o: usize) -> u32 {
        self.words[o / 4]
    }
    fn store(&mut self, o: usize, v: u32) {
        if o < TX_BUFFERS && o % 16 == 12 && v & desc::OWN != 0 {
            assert!(self.barrier);
            assert_eq!(self.words[o / 4], v & !desc::OWN);
        }
        self.barrier = false;
        self.words[o / 4] = v;
    }
}
fn running() -> Port<Memory> {
    let mut p = Port {
        hw: Memory::new(),
        mac: MAC,
        tx: 0,
        rx: 0,
        done: 0,
        active: false,
        counts: Counts::default(),
    };
    p.start(Link {
        speed: 1000,
        revision: 4,
    })
    .unwrap();
    p
}

#[test]
fn station_filter_and_fixed_dma_area() {
    assert_eq!(validate(0, MAC), Err(Error::Dma));
    assert_eq!(validate(BASE + 1, MAC), Err(Error::Dma));
    assert_eq!(validate(0xffff_f000, MAC), Err(Error::Dma));
    assert_eq!(validate(BASE, [1; 6]), Err(Error::Address));
    assert_eq!(validate(BASE, [0; 6]), Err(Error::Address));
    assert_eq!(validate(BASE, MAC), Ok(()));
    assert_eq!(queues(0), Err(Error::Fifo(0)));
    let mut p = running();
    assert_eq!(p.hw.read(EQOS + 8), 0);
    assert_eq!(p.hw.read(EQOS + 0x300), 0x8000_0504);
    assert_eq!(p.hw.read(EQOS + 0x304), 0x0302_0102);
    assert_eq!(p.hw.read(IRQ), 0);
    assert_eq!(p.hw.read(RX_CTRL) >> 1 & 0x3fff, BUFFER as u32);
    assert_eq!(
        p.hw.read(RX_TAIL) as u64,
        BASE + (RX_RING + RX * STRIDE) as u64
    );
    assert_eq!(p.hw.read(TX_TAIL) as u64, BASE);
}

#[test]
fn receive_wrap_drop_and_repost() {
    let mut p = running();
    let mut out = [0xcc; 1536];
    for i in 0..RX * 3 {
        let n = i % RX;
        let addr = RX_BUFFERS + n * BUFFER;
        let d = RX_RING + n * STRIDE;
        assert_eq!(p.hw.load(d) as u64, BASE + addr as u64);
        assert_eq!(p.hw.load(d + 12), desc::OWN | 1 << 24);
        assert_eq!(p.receive(&mut out), None);
        p.hw.store(d, 0xffff_ffff); // write-back replaces the original address
        p.hw.store(addr, i as u32);
        p.hw.store(addr + 60, 0x88776655);
        p.hw.store(d + 12, FRAME | 65);
        assert_eq!(p.receive(&mut out), Some(61));
        assert_eq!(out[0], i as u8);
        assert_eq!(&out[60..63], &[0x55, 0xcc, 0xcc]);
        assert_eq!(p.hw.load(d) as u64, BASE + addr as u64);
        assert_eq!(
            p.hw.read(RX_TAIL) as u64,
            BASE + (RX_RING + ((n + 1) % RX) * STRIDE) as u64
        );
    }
    for bad in [FRAME | 0x8000 | 64, FRAME | 1519, 64, FRAME | 0x7fff] {
        p.hw.store(RX_RING + p.rx * STRIDE + 12, bad);
        assert_eq!(p.receive(&mut out), None);
    }
    assert_eq!(p.counts.rx, (RX * 3) as u64);
    assert_eq!(p.counts.rx_dropped, 4);
}

#[test]
fn transmit_never_reuses_an_owned_buffer() {
    let mut p = running();
    assert!(!p.transmit(&[0; 13]));
    assert!(!p.transmit(&[0; 1515]));
    for i in 0..TX - 1 {
        assert!(p.transmit(&[i as u8; 61]));
    }
    assert!(!p.can_transmit());
    assert!(!p.transmit(&[99; 100]));
    assert_eq!(p.hw.load(STRIDE + 12), desc::OWN | FRAME | 61);
    assert_eq!(p.hw.load(TX_BUFFERS + BUFFER + 60), 1);
    for i in 0..TX * 3 {
        let n = i % TX;
        p.hw.store(n * STRIDE + 12, FRAME | if i == 0 { 4 } else { 0 });
        assert!(p.transmit(&[0x55; 1514]));
        assert!(!p.can_transmit());
        assert_eq!(p.hw.read(TX_TAIL) as u64, BASE + (n * STRIDE) as u64);
    }
    assert_eq!(p.counts.tx_errors, 1);
    assert_eq!(p.counts.tx, (TX * 3 - 1) as u64);
}

#[test]
fn stop_is_bounded_and_does_not_repost() {
    let mut p = running();
    assert_eq!(p.stop(), Ok(()));
    assert_eq!(p.hw.read(EQOS) & 3, 0);
    assert_eq!(p.hw.read(TX_CTRL) & 1, 0);
    assert_eq!(p.hw.read(RX_CTRL) & 1, 0);
    assert!(!p.can_transmit());
    let mut p = running();
    p.hw.stuck = true;
    assert_eq!(p.stop(), Err(Error::Timeout(Poll::Stop, 1)));
    assert!(!p.active);
}
