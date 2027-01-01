use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct Registers {
    words: BTreeMap<usize, u32>,
    stuck: bool,
    writes: Vec<(usize, u32)>,
    us: u64,
}
impl Registers {
    fn drive() -> Self {
        let mut hw = Self::default();
        hw.words.insert(LINK, 1);
        hw.words.insert(CONFIG, 0x5216_1d97);
        hw.words.insert(CONFIG + 8, 0x0108_0201);
        hw.words.insert(CONFIG + COMMAND, 1 << 20);
        hw.words.insert(CONFIG + BAR0, 4);
        hw.words.insert(CONFIG + 0x34, 0x40);
        hw.words.insert(CONFIG + 0x40, 0x5005);
        hw.words.insert(CONFIG + 0x50, 0x11);
        hw
    }
}
impl Io for Registers {
    fn read(&mut self, a: usize) -> u32 {
        *self.words.get(&a).unwrap_or(&0)
    }
    fn write(&mut self, a: usize, v: u32) {
        assert!(a != CONFIG + COMMAND && a != DBI + COMMAND);
        self.writes.push((a, v));
        let value = if a == CONFIG + BAR0 {
            (v & !0x3fff) | 4
        } else if self.stuck && a == ATU + 4 {
            0
        } else {
            v
        };
        self.words.insert(a, value);
    }
    fn barrier(&mut self) {}
    fn delay_us(&mut self, us: u32) {
        self.us += u64::from(us);
    }
}
impl Host for Registers {
    fn write16(&mut self, a: usize, v: u16) {
        assert!(a == CONFIG + COMMAND || a == DBI + COMMAND);
        let new = (self.read(a) & 0xffff0000) | u32::from(v);
        self.writes.push((a, new));
        self.words.insert(a, new);
    }
}

#[test]
fn train_only_four_lanes_and_bound_link_wait() {
    let mut hw = Registers::drive();
    setup(&mut hw);
    assert_eq!(hw.read(PIN) & 1, 0);
    assert_eq!(hw.read(P2U + 0x300a4), 160);
    assert_eq!(hw.read(P2U + 0x400a4), 0);
    assert_eq!(train(&mut hw), Ok(()));
    assert_eq!(hw.read(DBI + 0x20), 0x40004000);
    assert_eq!(hw.read(PIN) & 1, 1);
    assert_eq!(hw.read(CTRL) & LTSSM, LTSSM);
    hw.words.insert(LINK, 0);
    assert_eq!(train(&mut hw), Err(Error::Link(0)));
    assert!(hw.us < 2_000_000);
}

#[test]
fn outbound_windows_and_dma_sequence() {
    let mut hw = Registers::drive();
    let ep = configure(&mut hw, |_, _| {}).unwrap();
    assert_eq!(ep.bytes, 16384);
    assert_eq!(hw.read(ATU), 4);
    assert_eq!(hw.read(ATU + 20), 1 << 24);
    assert_eq!(hw.read(ATU + 512), 0);
    assert_eq!(hw.read(ATU + 512 + 8), 0x40000000);
    assert_eq!(hw.read(ATU + 512 + 12), 0x1b);
    assert_eq!(hw.read(ATU + 512 + 16), 0x400fffff);
    assert_eq!(hw.read(ATU + 512 + 20), 0x40000000);
    assert_eq!(hw.read(CONFIG + COMMAND), 0x100402);
    hw.words.insert(MEM + 0x14, 1);
    assert_eq!(ep.master(&mut hw, true), Err(Error::Config));
    hw.words.insert(MEM + 0x14, 0);
    ep.master(&mut hw, true).unwrap();
    assert_eq!(hw.read(CONFIG + COMMAND), 0x100406);
    ep.master(&mut hw, false).unwrap();
    assert_eq!(hw.read(CONFIG + COMMAND), 0x100402);
}

#[test]
fn ignore_other_endpoint_and_refuse_active_interrupts() {
    let mut hw = Registers::drive();
    hw.words.insert(CONFIG + 8, 0x01060101);
    assert!(matches!(
        configure(&mut hw, |_, _| {}),
        Err(Error::Class(_))
    ));
    assert!(hw.writes.iter().all(|(a, _)| *a >= ATU));
    let mut hw = Registers::drive();
    hw.words.insert(CONFIG + 0x50, 0x80000011);
    assert_eq!(configure(&mut hw, |_, _| {}), Err(Error::Config));
    assert_eq!(hw.read(CONFIG + COMMAND) & 7, 0);
    let mut hw = Registers::drive();
    hw.stuck = true;
    assert_eq!(configure(&mut hw, |_, _| {}), Err(Error::Window));
    assert_eq!(hw.us, 1000);
}
