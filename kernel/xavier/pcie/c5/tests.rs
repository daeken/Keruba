use super::*;
use std::collections::BTreeMap;

const TX: usize = 0x4004_e300;
const RX: usize = 0x4004_f300;
const TX_MSG: usize = TX + 128;
const RX_MSG: usize = RX + 128;
const DOORBELL: usize = 0x03c9_0300;
const ROOT_CAP: usize = DBI + 0x70;
const ENDPOINT_CAP: usize = CONFIG + 0x80;

struct Registers {
    words: BTreeMap<usize, u32>,
    requests: Vec<(u32, [u32; 3])>,
    command_writes: Vec<(usize, u16)>,
    power: u32,
    clock: bool,
    rate: u32,
    core_reset: bool,
    apb_reset: bool,
    us: u64,
    link_allowed: bool,
    rail_on_at: u64,
    bar5_mask: u32,
    allow_bus_master: bool,
}

impl Registers {
    fn new() -> Self {
        Self {
            words: BTreeMap::from([
                (0x03c0_0380, 0x8228),
                (DOORBELL + 4, 1 << 17),
                (DBI, ROOT_ID),
                (CMD_ROOT, 1 << 20),
                (DBI + 0x34, 0x70),
                (ROOT_CAP, 0x10),
                (ROOT_CAP + 4, 2),
                (ROOT_CAP + 8, 0xffff_0000),
                (ROOT_CAP + 0x30, 0x1234_0004),
                (CONFIG, ID),
                (CONFIG + 8, CLASS),
                (CONFIG + 0x2c, SUBSYSTEM),
                (CMD_ENDPOINT, 1 << 20),
                (CONFIG + 0x34, 0x40),
                (CONFIG + 0x40, 0x8011),
                (ENDPOINT_CAP, 0x10),
                (ENDPOINT_CAP + 4, 1),
                (ENDPOINT_CAP + 8, 0xfffe_0000),
                (PIN, (1 << 4) | (1 << 3)),
                (REFCLK_SEL + 0x10, 1),
                (SLOT_12V + 0x10, 1),
                (EP_BAR0, 0x3a20_0000),
                (EP_BAR5, 0x3a30_0000),
            ]),
            requests: Vec::new(),
            command_writes: Vec::new(),
            power: 0,
            clock: false,
            rate: 62_500_000,
            core_reset: true,
            apb_reset: true,
            us: 0,
            link_allowed: true,
            rail_on_at: 0,
            bar5_mask: 0xffff_f000,
            allow_bus_master: true,
        }
    }

    fn word(&self, addr: usize) -> u32 {
        *self.words.get(&addr).unwrap_or(&0)
    }

    fn linked(&self) -> bool {
        self.link_allowed
            && !self.core_reset
            && self.word(PIN) & PERST_N != 0
            && self.word(CTRL) & LTSSM != 0
    }

    fn ring(&mut self) {
        if self.word(TX + 4) == 1 {
            self.words.insert(RX + 4, 2);
        } else if self.word(RX + 4) == 2 {
            self.words.insert(RX + 4, 0);
        } else if self.word(TX) != self.word(TX + 64) {
            let code = self.word(TX_MSG);
            let data = [
                self.word(TX_MSG + 8),
                self.word(TX_MSG + 12),
                self.word(TX_MSG + 16),
            ];
            self.requests.push((code, data));
            let reply = match (code, data) {
                (0, [ping, 0, 0]) => ping * 2,
                (66, [2, 17, 0]) => self.power,
                (66, [1, 17, 1]) => {
                    self.power = 1;
                    0
                }
                (22, [0x0600_00e1, 0, 0]) => u32::from(self.clock),
                (22, [0x0700_00e1, 0, 0]) => {
                    assert_eq!(self.power, 1);
                    self.clock = true;
                    0
                }
                (22, [0x0100_00e1, 0, 0]) => self.rate,
                (22, [0x0200_00e1, 0, CORE_HZ]) => {
                    self.rate = CORE_HZ;
                    self.rate
                }
                (20, [command @ (1 | 2), 129, 0]) => {
                    self.core_reset = command == 1;
                    0
                }
                (20, [command @ (1 | 2), 130, 0]) => {
                    self.apb_reset = command == 1;
                    0
                }
                _ => panic!("unexpected BPMP request {code} {data:?}"),
            };
            let counter = self.word(TX);
            self.words.insert(TX + 64, counter);
            self.words.insert(RX_MSG + 8, reply);
            self.words.insert(RX, counter);
        }
    }

    fn open(&mut self) -> Result<Endpoint, Error> {
        let mut fw = Channel::open(self).unwrap();
        open(self, &mut fw, |_, _| {})
    }
}

const CMD_ROOT: usize = DBI + COMMAND;
const CMD_ENDPOINT: usize = CONFIG + COMMAND;

impl Io for Registers {
    fn read(&mut self, addr: usize) -> u32 {
        assert_eq!(addr & 3, 0);
        if (APPL..APPL + 4096).contains(&addr) {
            assert!(self.power == 1 && self.clock && !self.apb_reset);
        }
        match addr {
            LINK => u32::from(self.linked()),
            n if n == ROOT_CAP + 0x10 && self.linked() => (DLL_ACTIVE | GEN1_X1) << 16,
            _ => self.word(addr),
        }
    }

    fn write(&mut self, addr: usize, value: u32) {
        assert_eq!(addr & 3, 0);
        assert!(!matches!(addr, CMD_ROOT | CMD_ENDPOINT));
        if addr == DOORBELL {
            self.ring();
            return;
        }
        if addr == SLOT_12V && value & 3 == 3 {
            assert_eq!(self.word(PIN) & PERST_N, 0);
            assert_eq!(self.word(SLOT_3V3 + 0x10) & 1, 1);
            assert_eq!(self.word(SLOT_12V + 0x10) & 1, 0);
            assert_eq!(self.word(REFCLK_SEL + 0x10) & 1, 0);
            self.rail_on_at = self.us;
        }
        if addr == PIN && value & PERST_N != 0 && self.word(PIN) & PERST_N == 0 {
            assert!(self.us - self.rail_on_at >= 100_000);
            assert_eq!(self.word(CTRL) & LTSSM, LTSSM);
        }
        let written = match (addr, value) {
            (EP_BAR0, u32::MAX) => 0xfff0_0000,
            (EP_BAR5, u32::MAX) => self.bar5_mask,
            // Reject attempts to rely on byte-granular outbound limits.
            (reg, last) if reg == MEM_WINDOW + 16 => last | 0xffff,
            _ => value,
        };
        self.words.insert(addr, written);
    }

    fn barrier(&mut self) {}

    fn delay_us(&mut self, us: u32) {
        self.us += u64::from(us);
    }
}

impl Host for Registers {
    fn write16(&mut self, addr: usize, value: u16) {
        assert_eq!(addr & 3, 0);
        let mut value = value;
        if matches!(addr, CMD_ROOT | CMD_ENDPOINT) {
            self.command_writes.push((addr, value));
            if addr == CMD_ENDPOINT && !self.allow_bus_master {
                value &= !MASTER;
            }
        }
        self.words
            .insert(addr, (self.word(addr) & 0xffff_0000) | u32::from(value));
    }
}

#[test]
fn cold_start_validates_resources_and_keeps_dma_off() {
    let mut hw = Registers::new();
    let endpoint = hw.open().unwrap();
    assert_eq!(endpoint.link_status, DLL_ACTIVE | GEN1_X1);
    assert_eq!(
        (endpoint.id, endpoint.subsystem, endpoint.class),
        (ID, SUBSYSTEM, CLASS)
    );
    assert_eq!(
        hw.requests[1..4],
        [(66, [2, 17, 0]), (66, [1, 17, 1]), (66, [2, 17, 0])]
    );
    assert_eq!(hw.word(PIN) & 0x1d, 5);
    assert_eq!(hw.word(P2U[7] + 0xa4), 160);
    assert_eq!(hw.word(ROOT_CAP + 8), 0xffff_0020);
    assert_eq!(hw.word(ENDPOINT_CAP + 8), 0xfffe_0020);
    assert_eq!(hw.word(ROOT_CAP + 0x30), 0x1234_0001);
    assert_eq!(hw.word(CFG_WINDOW), 4);
    assert_eq!(hw.word(CFG_WINDOW + 20), BDF);
    assert_eq!(hw.word(MEM_WINDOW + 12), 0x1f);
    assert_eq!(hw.word(MEM_WINDOW + 16), 0x401f_ffff);
    assert_eq!(hw.word(MEM_WINDOW + 20), BUS_BAR0 as u32);
    assert_eq!(hw.word(DBI + 0x20), 0x4010_4000);
    assert_eq!(hw.word(EP_BAR0), BUS_BAR0 as u32);
    assert_eq!(hw.word(EP_BAR5), BUS_BAR5 as u32);
    assert_eq!(hw.word(CMD_ROOT) as u16, MEMORY_ONLY);
    assert_eq!(hw.word(CMD_ENDPOINT) as u16, MEMORY_ONLY);
    assert!(
        hw.command_writes
            .iter()
            .all(|(_, value)| value & MASTER == 0)
    );

    hw.command_writes.clear();
    endpoint.master(&mut hw, true).unwrap();
    endpoint.master(&mut hw, false).unwrap();
    assert_eq!(
        hw.command_writes,
        [
            (CMD_ROOT, DMA_ENABLED),
            (CMD_ENDPOINT, DMA_ENABLED),
            (CMD_ENDPOINT, MEMORY_ONLY),
            (CMD_ROOT, MEMORY_ONLY),
        ]
    );
}

#[test]
fn enumeration_failures_keep_bars_and_bridge_inactive() {
    let mut hw = Registers::new();
    hw.bar5_mask = 0xffff_e000;
    assert_eq!(hw.open(), Err(Error::Bar(0x24, 0xffff_e000)));
    assert_eq!(hw.word(EP_BAR0), 0x3a20_0000);
    assert_eq!(hw.word(EP_BAR5), 0x3a30_0000);
    assert_eq!(hw.word(CMD_ROOT) & 7, 0);
    assert_eq!(hw.word(CMD_ENDPOINT) & 7, 0);
    assert_eq!(hw.word(CFG_WINDOW + 4), 0);
    assert_eq!(hw.word(MEM_WINDOW + 4), 0);
    assert_eq!(hw.word(PIN) & PERST_N, 0);

    let mut hw = Registers::new();
    hw.words.insert(CONFIG + 0x2c, 0xffff_ffff);
    assert_eq!(
        hw.open(),
        Err(Error::Identity {
            class: CLASS,
            subsystem: 0xffff_ffff
        })
    );
    assert!(hw.command_writes.iter().all(|(addr, _)| *addr == CMD_ROOT));
}

#[test]
fn missing_link_times_out_and_master_failure_disables_upstream_dma() {
    let mut hw = Registers::new();
    hw.link_allowed = false;
    assert_eq!(hw.open(), Err(Error::Link(0)));
    assert!(hw.us < 1_300_000);
    assert_eq!(hw.word(CTRL) & LTSSM, 0);

    let mut hw = Registers::new();
    let endpoint = hw.open().unwrap();
    hw.allow_bus_master = false;
    assert_eq!(endpoint.master(&mut hw, true), Err(Error::Config));
    assert_eq!(hw.word(CMD_ROOT) & u32::from(MASTER), 0);
    hw.allow_bus_master = true;
    endpoint.master(&mut hw, true).unwrap();
    hw.link_allowed = false;
    assert_eq!(endpoint.master(&mut hw, false), Err(Error::Config));
    assert_eq!(hw.word(CMD_ROOT) & u32::from(MASTER), 0);
}
