extern crate std;

use self::std::vec::Vec;
use super::*;

const INPUT_HZ: u32 = 204_000_000;
const SECTORS: u32 = 60_014_592;
const BOOT_CONFIG: u8 = 0x48;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Firmware,
    Idle,
    Ready,
    Identifying,
    Standby,
    Transfer,
}

#[derive(Clone, Copy)]
enum Fault {
    None,
    NoInterrupt(u8),
    Status(u32),
    ReadNotReady,
    NoTransferDone,
    CrcAfterData,
    CardStatus,
    WriteNotReady,
    WriteDataTimeout,
    WriteProtected,
    WriteStatusProtected,
    WriteStaysProgramming,
    FlushStatusError,
}

struct Host {
    state: State,
    version: u16,
    caps: u32,
    power: u8,
    clock: u16,
    control: u8,
    control2: u16,
    timeout: u8,
    cqe: u32,
    reset: u8,
    reset_stuck: bool,
    lose_mode_on_cal: bool,
    calibrations: usize,
    cal_busy: u32,
    cal_config: u32,
    pad: u32,
    clock_unstable: bool,
    present: u32,
    intr: u32,
    enabled: u32,
    argument: u32,
    reply: u32,
    block: u32,
    transfer_mode: u16,
    snapshot_accesses: Vec<usize>,
    pending: [u8; SECTOR_BYTES],
    position: usize,
    partition: u8,
    retain_partition: bool,
    sector_size: u8,
    sectors: u32,
    voltage_ocr: u32,
    negotiates_sectors: bool,
    ready_in: u32,
    sends_busy_irq: bool,
    holds_dat0_low: bool,
    op_calls: u32,
    fault: Fault,
    delay: u64,
    mmio_writes: usize,
    commands: Vec<(u8, u32, u32)>,
    events: Vec<Event>,
    reads: usize,
    revision: u8,
    cmdq_mode: u8,
    cache_ctrl: u8,
    cache_kib: u32,
    write_target: Option<u32>,
    written: Vec<(u32, [u8; SECTOR_BYTES])>,
    words_written: usize,
    write_busy_us: u32,
    write_irq_delay_us: u32,
    write_irq: Option<(u64, u32)>,
    flush_busy_us: u32,
    busy_until: Option<u64>,
    write_statuses: Vec<u32>,
    flushes: usize,
}

impl Host {
    fn firmware() -> Self {
        Self {
            state: State::Firmware,
            version: 0x0204,
            caps: 0x1fef_0000,
            power: 0x0b,
            clock: 7,
            control: 0xfe,
            control2: 0xb0cf,
            timeout: 0,
            cqe: 0,
            reset: 0,
            reset_stuck: false,
            lose_mode_on_cal: false,
            calibrations: 0,
            cal_busy: 3,
            cal_config: 0x2038_7778,
            pad: 0x47,
            clock_unstable: false,
            present: DAT0_HIGH | INHIBIT_CMD | INHIBIT_DAT | BUFFER_READ,
            intr: CMD_DONE | TRANSFER_DONE | READ_READY,
            enabled: u32::MAX,
            argument: 0,
            reply: 0,
            block: 0,
            transfer_mode: 0,
            snapshot_accesses: Vec::new(),
            pending: [0; SECTOR_BYTES],
            position: 0,
            partition: BOOT_CONFIG | 1,
            retain_partition: false,
            sector_size: 0,
            sectors: SECTORS,
            voltage_ocr: OCR_VOLTAGES,
            negotiates_sectors: true,
            ready_in: 2,
            sends_busy_irq: true,
            holds_dat0_low: false,
            op_calls: 0,
            fault: Fault::None,
            delay: 0,
            mmio_writes: 0,
            commands: Vec::new(),
            events: Vec::new(),
            reads: 0,
            revision: 8,
            cmdq_mode: 0,
            cache_ctrl: 0,
            cache_kib: 0,
            write_target: None,
            written: Vec::new(),
            words_written: 0,
            write_busy_us: 0,
            write_irq_delay_us: 0,
            write_irq: None,
            flush_busy_us: 0,
            busy_until: None,
            write_statuses: Vec::new(),
            flushes: 0,
        }
    }

    fn program(&mut self, busy_us: u32) {
        if busy_us == 0 {
            self.present = (self.present | DAT0_HIGH) & !INHIBIT_DAT;
        } else {
            self.present = (self.present | INHIBIT_DAT) & !DAT0_HIGH;
            self.busy_until = Some(self.delay + u64::from(busy_us));
        }
    }

    fn issue(&mut self, word: u32) {
        let cmd = (word >> 24) as u8;
        let arg = self.argument;
        self.commands.push((cmd, arg, word));
        assert_eq!(self.clock & CLOCK_CARD_ENABLE, CLOCK_CARD_ENABLE);
        if self.control == 0x20 {
            assert!(matches!(cmd, 6 | 8 | 13 | 17 | 24));
            assert_eq!(self.control2, 0x3005);
        } else {
            assert_eq!(self.control & WIDTH_SPEED_DMA, 0);
            assert_eq!(self.control2 & MODE_TUNING_PRESET_V4, 0);
        }
        let low_flags = (word >> 16) & 0xff;
        self.transfer_mode = word as u16;
        assert_eq!(
            self.transfer_mode,
            match cmd {
                8 | 17 => 0x10, // Existing single-block reads.
                24 => 0x02,     // Count enabled, write direction, single-block PIO.
                _ => 0,
            }
        );
        assert_eq!(
            low_flags,
            match cmd {
                0 => 0,
                1 => 2,
                2 => 9,
                3 | 6 | 13 => 0x1a,
                7 => 0x1b,
                8 | 17 | 24 => 0x3a,
                _ => panic!("unexpected MMC command {cmd}"),
            }
        );
        if matches!(self.fault, Fault::NoInterrupt(failed) if failed == cmd) {
            return;
        }
        self.intr |= CMD_DONE;
        self.reply = 0;
        match cmd {
            0 => {
                assert_eq!(arg, 0);
                if !self.retain_partition {
                    self.partition &= !7;
                }
                self.state = State::Idle;
            }
            1 => {
                assert_eq!(self.state, State::Idle);
                self.reply = self.voltage_ocr;
                if arg != 0 {
                    assert_eq!(arg, OCR_SECTOR | self.voltage_ocr);
                    self.op_calls += 1;
                    if self.op_calls >= self.ready_in {
                        self.reply |= OCR_READY;
                        if self.negotiates_sectors {
                            self.reply |= OCR_SECTOR;
                        }
                        self.state = State::Ready;
                    }
                }
            }
            2 => {
                assert_eq!(self.state, State::Ready);
                assert_eq!(arg, 0);
                self.state = State::Identifying;
            }
            3 => {
                assert_eq!(self.state, State::Identifying);
                assert_eq!(arg, RCA_ARG);
                self.state = State::Standby;
            }
            7 => {
                assert_eq!(self.state, State::Standby);
                assert_eq!(arg, RCA_ARG);
                self.state = State::Transfer;
                if self.holds_dat0_low {
                    self.present = (self.present & !DAT0_HIGH) | INHIBIT_DAT;
                } else if self.sends_busy_irq {
                    self.intr |= TRANSFER_DONE;
                }
            }
            13 => {
                assert_eq!(self.state, State::Transfer);
                let expected_rca = if self.control == 0x20 { 2 } else { 1 };
                assert_eq!(arg, expected_rca << 16);
                self.reply = if let Fault::Status(reply) = self.fault {
                    reply
                } else if self.flushes != 0 && matches!(self.fault, Fault::FlushStatusError) {
                    R1_TRANSFER | R1_READY | (1 << 7)
                } else if self.written.is_empty() {
                    R1_TRANSFER | R1_READY
                } else if matches!(self.fault, Fault::WriteStaysProgramming) {
                    7 << 9
                } else if matches!(self.fault, Fault::WriteStatusProtected) {
                    R1_TRANSFER | R1_READY | (1 << 26)
                } else if self.write_statuses.is_empty() {
                    R1_TRANSFER | R1_READY
                } else {
                    self.write_statuses.remove(0)
                };
            }
            8 | 17 => {
                assert_eq!(self.state, State::Transfer);
                assert_eq!(self.block, 0x1_0200);
                if cmd == 8 {
                    assert_eq!(arg, 0);
                    self.pending.fill(0);
                    self.pending[61] = self.sector_size;
                    self.pending[179] = self.partition;
                    self.pending[EXT_REVISION] = self.revision;
                    self.pending[EXT_CMDQ_MODE_EN] = self.cmdq_mode;
                    self.pending[EXT_CACHE_CTRL] = self.cache_ctrl;
                    self.pending[EXT_CACHE_SIZE..][..4]
                        .copy_from_slice(&self.cache_kib.to_le_bytes());
                    if self.control == 0x20 {
                        self.pending[185] = 2;
                    }
                    self.pending[212..216].copy_from_slice(&self.sectors.to_le_bytes());
                } else {
                    assert!(arg < self.sectors);
                    if matches!(self.fault, Fault::CardStatus) {
                        self.reply = 1 << 31;
                        return;
                    }
                    self.pending = self
                        .written
                        .iter()
                        .rev()
                        .find_map(|&(lba, data)| (lba == arg).then_some(data))
                        .unwrap_or_else(|| sector(arg));
                }
                self.position = 0;
                self.present |= INHIBIT_DAT;
                self.intr |= READ_READY;
                if !matches!(self.fault, Fault::ReadNotReady) {
                    self.present |= BUFFER_READ;
                }
            }
            24 => {
                assert_eq!(self.state, State::Transfer);
                assert_eq!(self.partition & 7, 0);
                assert_eq!(self.block, 0x1_0200);
                assert!(arg < self.sectors);
                if matches!(self.fault, Fault::WriteProtected) {
                    self.reply = 1 << 26;
                    return;
                }
                self.write_target = Some(arg);
                self.position = 0;
                self.present |= INHIBIT_DAT;
                self.intr |= WRITE_READY;
                if !matches!(self.fault, Fault::WriteNotReady) {
                    self.present |= BUFFER_WRITE;
                }
            }
            6 => {
                assert_eq!(self.state, State::Transfer);
                assert_eq!(self.partition & 7, 0);
                assert_eq!(arg, 0x0320_0101);
                assert_eq!(self.cache_ctrl, 1);
                self.flushes += 1;
                self.program(self.flush_busy_us);
            }
            _ => unreachable!(),
        }
    }
}

fn sector(lba: u32) -> [u8; SECTOR_BYTES] {
    core::array::from_fn(|index| (lba as usize * 83 + index * 17 + index / 64) as u8)
}

impl Io for Host {
    fn read8(&mut self, offset: usize) -> u8 {
        match offset {
            HOST_CONTROL => {
                self.snapshot_accesses.push(HOST_CONTROL);
                self.control
            }
            POWER => self.power,
            RESET => self.reset,
            TIMEOUT => self.timeout,
            _ => panic!("unexpected byte read at {offset:#x}"),
        }
    }

    fn read16(&mut self, offset: usize) -> u16 {
        match offset {
            CLOCK => self.clock,
            VERSION => self.version,
            HOST_CONTROL2 => self.control2,
            TRANSFER_COMMAND => {
                self.snapshot_accesses.push(TRANSFER_COMMAND);
                self.transfer_mode
            }
            _ => panic!("unexpected halfword read at {offset:#x}"),
        }
    }

    fn read32(&mut self, offset: usize) -> u32 {
        match offset {
            PRESENT => self.present,
            CAPABILITIES => self.caps,
            VENDOR_SYS_SW_CTRL => 0xb860_0002,
            0x1e0 => self.pad,
            0x1e4 => self.cal_config,
            0x1ec if self.calibrations != 0 && self.cal_busy > 0 => {
                self.cal_busy -= 1;
                1 << 31
            }
            0x1ec => 0x2211,
            CQE_CONFIG => self.cqe,
            INT_STATUS => self.intr & self.enabled,
            INT_ENABLE => self.enabled,
            BLOCK_SIZE_COUNT => {
                self.snapshot_accesses.push(BLOCK_SIZE_COUNT);
                self.block
            }
            RESPONSE => {
                assert!(matches!(
                    self.commands.last(),
                    Some((1 | 3 | 6 | 7 | 8 | 13 | 17 | 24, _, _))
                ));
                self.reply
            }
            DATA_PORT => {
                assert!(self.present & BUFFER_READ != 0);
                assert_eq!(self.intr & READ_READY, 0);
                let word = u32::from_le_bytes(
                    self.pending[self.position..self.position + 4]
                        .try_into()
                        .unwrap(),
                );
                self.position += 4;
                self.reads += 1;
                if self.position == SECTOR_BYTES {
                    self.present &= !(BUFFER_READ | INHIBIT_DAT);
                    if !matches!(self.fault, Fault::NoTransferDone) {
                        self.intr |= TRANSFER_DONE;
                    }
                    if matches!(self.fault, Fault::CrcAfterData) {
                        self.intr |= (1 << 21) | (1 << 15);
                    }
                }
                word
            }
            _ => panic!("unexpected word read at {offset:#x}"),
        }
    }

    fn write8(&mut self, offset: usize, value: u8) {
        self.mmio_writes += 1;
        match offset {
            HOST_CONTROL => self.control = value,
            TIMEOUT => {
                assert_eq!(value, 0x0e);
                self.timeout = value;
            }
            RESET => {
                self.snapshot_accesses.push(RESET);
                assert_eq!(value, 6);
                if self.reset_stuck {
                    self.reset = value;
                } else {
                    self.reset = 0;
                    self.present &= !(INHIBIT_CMD | INHIBIT_DAT | BUFFER_READ | BUFFER_WRITE);
                    self.write_target = None;
                    self.write_irq = None;
                }
            }
            _ => panic!("unexpected byte write at {offset:#x}"),
        }
    }

    fn write16(&mut self, offset: usize, value: u16) {
        self.mmio_writes += 1;
        match offset {
            CLOCK => {
                self.clock = value & !CLOCK_INT_STABLE;
                if value & CLOCK_INT_ENABLE != 0 && !self.clock_unstable {
                    self.clock |= CLOCK_INT_STABLE;
                }
            }
            HOST_CONTROL2 => {
                assert_eq!(self.clock & CLOCK_CARD_ENABLE, 0);
                self.control2 = value;
            }
            _ => panic!("unexpected halfword write at {offset:#x}"),
        }
    }

    fn write32(&mut self, offset: usize, value: u32) {
        self.mmio_writes += 1;
        match offset {
            INT_ENABLE => self.enabled = value | (1 << 15),
            INT_SIGNAL => assert_eq!(value, 0),
            INT_STATUS => {
                assert_eq!(value & (1 << 15), 0);
                self.intr &= !value;
                if self.intr & 0xffff_0000 == 0 {
                    self.intr &= !(1 << 15);
                }
            }
            0x1e0 => {
                assert_eq!(self.clock & CLOCK_CARD_ENABLE, 0);
                assert_eq!(self.pad & 0x7fff_ffff, value & 0x7fff_ffff);
                self.pad = value;
            }
            0x1e4 => {
                assert_eq!(self.clock & CLOCK_CARD_ENABLE, 0);
                assert_eq!(self.pad, 0x8000_0047);
                assert_eq!(self.cal_config & 0x5fff_ffff, value & 0x5fff_ffff);
                if value & 0x8000_0000 != 0 {
                    assert_eq!(value, 0xa038_7778);
                    self.calibrations += 1;
                    if self.lose_mode_on_cal {
                        self.control2 ^= 1;
                    }
                }
                self.cal_config = value & 0x7fff_ffff;
            }
            ARG => self.argument = value,
            BLOCK_SIZE_COUNT => self.block = value,
            TRANSFER_COMMAND => self.issue(value),
            DATA_PORT => {
                assert_ne!(self.present & BUFFER_WRITE, 0);
                assert_eq!(self.intr & WRITE_READY, 0);
                self.pending[self.position..self.position + 4]
                    .copy_from_slice(&value.to_le_bytes());
                self.position += 4;
                self.words_written += 1;
                if self.position == SECTOR_BYTES {
                    self.written
                        .push((self.write_target.take().unwrap(), self.pending));
                    self.present &= !BUFFER_WRITE;
                    self.program(self.write_busy_us);
                    let interrupt = match self.fault {
                        Fault::NoTransferDone => 0,
                        Fault::CrcAfterData => TRANSFER_DONE | (1 << 21) | (1 << 15),
                        Fault::WriteDataTimeout => (1 << 20) | (1 << 15),
                        _ => TRANSFER_DONE,
                    };
                    if self.write_irq_delay_us == 0 {
                        self.intr |= interrupt;
                    } else {
                        self.write_irq =
                            Some((self.delay + u64::from(self.write_irq_delay_us), interrupt));
                    }
                }
            }
            _ => panic!("unexpected word write at {offset:#x}"),
        }
    }

    fn delay_us(&mut self, us: u32) {
        self.delay += u64::from(us);
        if self.busy_until.is_some_and(|until| self.delay >= until) {
            self.busy_until = None;
            self.present = (self.present | DAT0_HIGH) & !INHIBIT_DAT;
        }
        if let Some((at, irq)) = self.write_irq
            && self.delay >= at
        {
            self.intr |= irq;
            self.write_irq = None;
        }
    }

    fn trace(&mut self, event: Event) {
        self.events.push(event);
    }
}

#[test]
fn probe_is_read_only_and_rejects_an_unavailable_controller() {
    let mut io = Host::firmware();
    let status = probe(&mut io).unwrap();
    assert_eq!(status.version, 0x0204);
    assert_eq!(status.power, 0x0b);
    assert_eq!(status.cqe_config, Some(0));
    assert_eq!(status.capabilities, 0x1fef_0000);
    assert_eq!(io.mmio_writes, 0);
    assert!(io.commands.is_empty());
    io.version = u16::MAX;
    assert_eq!(probe(&mut io), Err(Error::HostUnavailable));
    assert_eq!(io.mmio_writes, 0);
}

#[test]
fn initializes_from_firmware_and_reads_user_lbas_zero_and_one() {
    let mut io = Host::firmware();
    let card = Card::initialize(&mut io, INPUT_HZ).unwrap();
    assert_eq!(card.sectors(), SECTORS);
    assert_eq!(card.clock_hz(), 17_000_000);
    assert_eq!(io.partition, BOOT_CONFIG);
    assert_eq!(io.power, 0x0b);
    assert_eq!(io.control2 & 8, 8);
    assert_eq!(io.op_calls, 2);
    assert_eq!(
        io.commands
            .iter()
            .map(|command| command.0)
            .collect::<Vec<_>>(),
        [0, 1, 1, 1, 2, 3, 7, 13, 8]
    );
    assert_eq!(io.events.first(), Some(&Event::Clock(400_000)));
    assert_eq!(io.events.last(), Some(&Event::Ready(SECTORS)));
    let mut out = [0; SECTOR_BYTES];
    for lba in [0, 1, SECTORS - 1] {
        card.read_sector(&mut io, u64::from(lba), &mut out).unwrap();
        assert_eq!(out, sector(lba));
        assert!(matches!(io.commands.last(), Some(&(17, arg, _)) if arg == lba));
    }
    assert_eq!(io.reads, 4 * SECTOR_BYTES / 4);
    let commands = io.commands.len();
    let unchanged = out;
    for lba in [u64::from(SECTORS), u64::MAX] {
        assert_eq!(
            card.read_sector(&mut io, lba, &mut out),
            Err(Error::OutOfRange)
        );
    }
    assert_eq!(io.commands.len(), commands);
    assert_eq!(out, unchanged);
}

#[test]
fn checks_clock_rate_rounding_and_admits_a_slow_transfer_clock() {
    let clk = CardClock::new(816_000_000, 400_000).unwrap();
    assert_eq!(clk.divider, 0xfcc0);
    assert_eq!(clk.hz, 400_000);
    assert!(matches!(
        CardClock::new(820_000_000, 400_000),
        Err(Error::ClockRate)
    ));
    assert_eq!(CardClock::new(399_999, 400_000).unwrap().divider, 0);
    let mut io = Host::firmware();
    io.sends_busy_irq = false;
    let card = Card::initialize_at(&mut io, INPUT_HZ, 400_000).unwrap();
    assert_eq!(card.clock_hz(), 400_000);
    assert!(io.delay < 100_000);
}

#[test]
fn checks_host_preconditions_without_disturbing_firmware() {
    let mut io = Host::firmware();
    io.cqe = 1;
    assert_eq!(
        Card::initialize(&mut io, INPUT_HZ),
        Err(Error::HostQueueActive)
    );
    io.cqe = 0;
    io.power = 0;
    assert_eq!(
        Card::initialize(&mut io, INPUT_HZ),
        Err(Error::HostPowerOff)
    );
    assert_eq!(Card::initialize(&mut io, 0), Err(Error::ClockRate));
    assert_eq!(io.mmio_writes, 0);
    assert!(io.commands.is_empty());
}

#[test]
fn rejects_an_unverified_partition_or_sector_format() {
    let mut io = Host::firmware();
    io.retain_partition = true;
    assert_eq!(
        Card::initialize(&mut io, INPUT_HZ),
        Err(Error::NonUserPartition(1))
    );
    assert!(
        io.commands
            .iter()
            .all(|entry| !matches!(entry.0, 6 | 17 | 24))
    );
    let mut io = Host::firmware();
    io.sector_size = 1;
    assert_eq!(
        Card::initialize(&mut io, INPUT_HZ),
        Err(Error::UnsupportedSectorSize(1))
    );
    let mut io = Host::firmware();
    io.sectors = 0;
    assert_eq!(
        Card::initialize(&mut io, INPUT_HZ),
        Err(Error::InvalidCapacity)
    );
}

#[test]
fn times_out_reset_clock_and_card_initialization() {
    let mut io = Host::firmware();
    io.reset_stuck = true;
    assert_eq!(
        Card::initialize(&mut io, INPUT_HZ),
        Err(Error::Timeout(Wait::Reset))
    );
    assert_eq!(io.delay, u64::from(HOST_TIMEOUT_US));

    let mut io = Host::firmware();
    io.clock_unstable = true;
    assert_eq!(
        Card::initialize(&mut io, INPUT_HZ),
        Err(Error::Timeout(Wait::Clock))
    );
    assert_eq!(io.delay, u64::from(HOST_TIMEOUT_US));
    assert_eq!(io.clock & CLOCK_CARD_ENABLE, 0);

    let mut io = Host::firmware();
    io.fault = Fault::NoInterrupt(1);
    assert_eq!(
        Card::initialize(&mut io, INPUT_HZ),
        Err(Error::Timeout(Wait::Command))
    );
    assert!(io.delay <= u64::from(HOST_TIMEOUT_US) + 2000);

    let mut io = Host::firmware();
    io.ready_in = u32::MAX;
    assert_eq!(
        Card::initialize(&mut io, INPUT_HZ),
        Err(Error::Timeout(Wait::OpCond))
    );
    assert_eq!(io.op_calls, OP_COND_ATTEMPTS);
    assert_eq!(
        io.delay,
        u64::from(OP_COND_ATTEMPTS * STATUS_INTERVAL_US + 2000)
    );

    let mut io = Host::firmware();
    io.holds_dat0_low = true;
    assert_eq!(
        Card::initialize(&mut io, INPUT_HZ),
        Err(Error::Timeout(Wait::Busy))
    );
    assert!(io.delay >= u64::from(DATA_TIMEOUT_US));

    let mut io = Host::firmware();
    io.negotiates_sectors = false;
    assert_eq!(
        Card::initialize(&mut io, INPUT_HZ),
        Err(Error::UnsupportedOcr(OCR_READY | OCR_VOLTAGES))
    );
}

#[test]
fn an_inhibited_command_never_touches_the_sector_buffer() {
    let mut io = Host::firmware();
    let card = Card::initialize(&mut io, INPUT_HZ).unwrap();
    io.present |= INHIBIT_CMD;
    let old = io.commands.len();
    let mut sector = [0x7c; SECTOR_BYTES];
    assert_eq!(
        card.read_sector(&mut io, 0, &mut sector),
        Err(Error::Timeout(Wait::Inhibit))
    );
    assert_eq!(io.commands.len(), old);
    assert_eq!(sector, [0x7c; SECTOR_BYTES]);
}

#[test]
fn failures_do_not_publish_partial_or_unverified_data() {
    for (fault, expected) in [
        (Fault::NoInterrupt(17), Error::Timeout(Wait::Command)),
        (Fault::ReadNotReady, Error::Timeout(Wait::ReadBuffer)),
        (Fault::NoTransferDone, Error::Timeout(Wait::Transfer)),
        (
            Fault::CrcAfterData,
            Error::Interrupt(TRANSFER_DONE | (1 << 21) | (1 << 15)),
        ),
        (
            Fault::CardStatus,
            Error::CardStatus {
                command: 17,
                status: 1 << 31,
            },
        ),
    ] {
        let mut io = Host::firmware();
        let card = Card::initialize(&mut io, INPUT_HZ).unwrap();
        io.fault = fault;
        let before = io.delay;
        let mut out = [0xa5; SECTOR_BYTES];
        assert_eq!(card.read_sector(&mut io, 1, &mut out), Err(expected));
        assert_eq!(out, [0xa5; SECTOR_BYTES]);
        assert!(io.delay - before <= u64::from(DATA_TIMEOUT_US));
        assert_eq!(io.events.last(), Some(&Event::Failure(expected)));
        io.fault = Fault::None;
        card.read_sector(&mut io, 0, &mut out).unwrap();
        assert_eq!(out, sector(0));
    }
}

fn selected() -> Host {
    let mut io = Host::firmware();
    io.state = State::Transfer;
    io.control = 0x20;
    io.control2 = 0x3005; // CBoot handoff on the Xavier
    io.partition = BOOT_CONFIG;
    io.present = DAT0_HIGH;
    io
}

#[test]
fn keeps_selected_card_timing_and_proves_user_area_before_read() {
    let mut io = selected();
    let c = Card::from_firmware(&mut io, 102_000_000).unwrap();
    assert_eq!(c.sectors(), SECTORS);
    assert_eq!(c.clock_hz(), 102_000_000);
    let mut block = [0; 512];
    c.read_sector(&mut io, 40, &mut block).unwrap();
    assert_eq!(block, sector(40));
    assert_eq!((io.control, io.control2, io.clock), (0x20, 0x3005, 7));
    assert_eq!(io.commands.iter().map(|t| t.0).collect::<Vec<_>>(), [8, 17]);
}

#[test]
fn firmware_path_requires_ready_high_capacity_user_card() {
    let mut io = selected();
    io.sectors = 4_194_304;
    assert_eq!(
        Card::from_firmware(&mut io, INPUT_HZ),
        Err(Error::InvalidCapacity)
    );
    let mut io = selected();
    io.partition |= 2;
    assert_eq!(
        Card::from_firmware(&mut io, INPUT_HZ),
        Err(Error::NonUserPartition(2))
    );
    let mut io = selected();
    io.clock = 3;
    assert_eq!(
        Card::from_firmware(&mut io, INPUT_HZ),
        Err(Error::ClockRate)
    );
    assert!(io.commands.is_empty());
    let mut io = selected();
    io.present |= INHIBIT_DAT;
    assert_eq!(
        Card::from_firmware(&mut io, INPUT_HZ),
        Err(Error::Timeout(Wait::Inhibit))
    );
    assert!(io.commands.is_empty());
}

#[test]
fn root_can_keep_firmware_timing_only_after_an_addressed_status() {
    for cache in [false, true] {
        let mut io = selected();
        io.cache_ctrl = u8::from(cache);
        io.cache_kib = 512;
        let mut card = Card::firmware_root(&mut io, 102_000_000).unwrap();
        assert!(card.writable());
        assert_eq!(card.clock_hz(), 102_000_000);
        assert_eq!(
            io.commands
                .iter()
                .map(|&(c, a, _)| (c, a))
                .collect::<Vec<_>>(),
            [(8, 0), (13, 2 << 16)]
        );
        let sample = sector(57);
        card.write_sector(&mut io, 41, &sample).unwrap();
        card.flush(&mut io).unwrap();
        let mut read = [0; SECTOR_BYTES];
        card.read_sector(&mut io, 41, &mut read).unwrap();
        assert_eq!(read, sample);
        assert_eq!(io.flushes, usize::from(cache));
        assert_eq!(
            (io.control, io.control2, io.clock, io.partition),
            (0x20, 0x3005, 7, BOOT_CONFIG)
        );
        assert_eq!(io.written, [(41, sample)]);
    }
}

fn reset_count(io: &Host) -> usize {
    io.snapshot_accesses
        .iter()
        .filter(|&&reg| reg == RESET)
        .count()
}

#[test]
fn firmware_root_calibrates_once_between_reads_and_the_first_transmit() {
    let mut io = selected();
    let mut card = Card::firmware_root(&mut io, 102_000_000).unwrap();
    let data = sector(11);
    for lba in 0..32 {
        card.read_sector(&mut io, lba, &mut [0; SECTOR_BYTES])
            .unwrap();
    }
    card.flush(&mut io).unwrap();
    assert_eq!(
        card.write_sector(&mut io, u64::from(SECTORS), &data),
        Err(WriteError::Io(Error::OutOfRange))
    );
    assert_eq!(reset_count(&io), 0);
    assert_eq!(io.calibrations, 0);
    let first = io.events.len();
    card.write_sector(&mut io, 51, &data).unwrap();
    assert_eq!(io.calibrations, 1);
    assert!(matches!(
        io.events[first..],
        [
            Event::WritePrepared(
                WriteSetup {
                    control: 0x20,
                    control2: 0x3005,
                    system: 0xb860_0002,
                    clock: 7,
                    ..
                },
                0x2211
            ),
            Event::Command(13),
            Event::Command(24),
            Event::WriteSample(WriteSample {
                point: WritePoint::Ready,
                blocks: 1,
                ..
            }),
            Event::WriteSample(WriteSample {
                point: WritePoint::Filled,
                ..
            }),
            Event::WriteSample(WriteSample {
                point: WritePoint::Complete,
                status: TRANSFER_DONE,
                ..
            }),
            Event::Command(13)
        ]
    ));
    let mut read = [0; SECTOR_BYTES];
    card.read_sector(&mut io, 51, &mut read).unwrap();
    assert_eq!(read, data);
    card.write_sector(&mut io, 52, &data).unwrap();
    assert_eq!(io.written, [(51, data), (52, data)]);
    assert_eq!(io.calibrations, 1);
    assert_eq!(
        io.events
            .iter()
            .filter(|e| matches!(e, Event::WriteSample(_)))
            .count(),
        3
    );
}

#[test]
fn first_write_never_resets_an_active_host_or_retries_after_failure() {
    for present in [
        0,
        DAT0_HIGH | INHIBIT_CMD,
        DAT0_HIGH | INHIBIT_DAT,
        DAT0_HIGH | (1 << 2),
        DAT0_HIGH | (1 << 8),
        DAT0_HIGH | (1 << 9),
        DAT0_HIGH | BUFFER_READ,
        0x01fb_01f6,
    ] {
        let mut io = selected();
        let mut card = Card::firmware_root(&mut io, 102_000_000).unwrap();
        io.present = present;
        let count = io.commands.len();
        assert_eq!(
            card.write_sector(&mut io, 8, &sector(8)),
            Err(WriteError::Io(Error::Timeout(Wait::Busy)))
        );
        assert_eq!(io.delay, u64::from(DATA_TIMEOUT_US));
        io.present = DAT0_HIGH;
        assert!(!card.writable());
        assert_eq!(
            card.write_sector(&mut io, 8, &sector(8)),
            Err(WriteError::Unavailable)
        );
        assert_eq!(card.flush(&mut io), Err(WriteError::Unavailable));
        assert_eq!(reset_count(&io), 0);
        assert_eq!(io.calibrations, 0);
        assert_eq!(io.commands.len(), count);
        assert_eq!(io.words_written, 0);
    }
}

#[test]
fn stuck_calibration_or_lost_mode_rejects_first_write_before_cmd24() {
    for stuck in [false, true] {
        let mut io = selected();
        let mut card = Card::firmware_root(&mut io, 102_000_000).unwrap();
        if stuck {
            io.cal_busy = 100_000;
        }
        io.lose_mode_on_cal = !stuck;
        let error = if stuck {
            Error::Timeout(Wait::Calibration)
        } else {
            Error::WriteSetupChanged
        };
        let count = io.commands.len();
        assert_eq!(
            card.write_sector(&mut io, 5, &sector(5)),
            Err(WriteError::Io(error))
        );
        assert_eq!(io.events.last(), Some(&Event::Failure(error)));
        assert_eq!(io.calibrations, 1);
        assert_eq!(reset_count(&io), 0);
        assert_eq!((io.pad, io.clock), (0x47, 7));
        assert_eq!(io.cal_config, if stuck { 0x0038_7778 } else { 0x2038_7778 });
        assert_eq!(io.commands.len(), count);
        assert_eq!(io.words_written, 0);
        assert!(!card.writable());
    }
}

#[test]
fn first_write_still_requires_card_ready_after_calibration() {
    let mut io = selected();
    let mut card = Card::firmware_root(&mut io, 102_000_000).unwrap();
    io.fault = Fault::NoInterrupt(13);
    assert_eq!(
        card.write_sector(&mut io, 1, &sector(1)),
        Err(WriteError::Io(Error::Timeout(Wait::Command)))
    );
    assert!(!card.writable());
    assert_eq!(io.commands.last().unwrap().0, 13);
    assert_eq!(io.words_written, 0);
}

#[test]
fn warm_root_refuses_unconfirmed_address_state_and_cache() {
    for (fault, expected) in [
        (Fault::NoInterrupt(13), Error::Timeout(Wait::Command)),
        (Fault::Status(R1_TRANSFER), Error::Timeout(Wait::CardReady)),
        (
            Fault::Status(R1_READY | (3 << 9)),
            Error::Timeout(Wait::CardReady),
        ),
        (
            Fault::Status(1 << 31),
            Error::CardStatus {
                command: 13,
                status: 1 << 31,
            },
        ),
    ] {
        let mut io = selected();
        io.fault = fault;
        assert_eq!(Card::firmware_root(&mut io, INPUT_HZ), Err(expected));
        assert!(io.commands.iter().all(|c| matches!(c.0, 8 | 13)));
        assert!(io.written.is_empty());
    }
    let mut io = selected();
    io.partition |= 1;
    assert_eq!(
        Card::firmware_root(&mut io, INPUT_HZ),
        Err(Error::NonUserPartition(1))
    );
    assert_eq!(io.commands.len(), 1);
    for (queue, cache) in [(1, 0), (0, 1)] {
        let mut io = selected();
        io.cmdq_mode = queue;
        io.cache_ctrl = cache;
        let mut card = Card::firmware_root(&mut io, INPUT_HZ).unwrap();
        assert!(!card.writable());
        assert_eq!(
            card.write_sector(&mut io, 20, &sector(20)),
            Err(WriteError::Unavailable)
        );
        assert_eq!(io.commands.len(), 1);
    }
}

#[test]
fn firmware_and_inconsistent_ext_csd_do_not_authorize_writes() {
    let mut io = selected();
    let mut card = Card::from_firmware(&mut io, INPUT_HZ).unwrap();
    let before = io.mmio_writes;
    assert_eq!(
        card.write_sector(&mut io, 0, &sector(9)),
        Err(WriteError::Unavailable)
    );
    assert_eq!(card.flush(&mut io), Err(WriteError::Unavailable));
    assert_eq!(io.mmio_writes, before);

    for (revision, cache_ctrl, cache_kib) in [(8, 1, 0), (5, 1, 512), (8, 2, 512)] {
        let mut io = Host::firmware();
        io.revision = revision;
        io.cache_ctrl = cache_ctrl;
        io.cache_kib = cache_kib;
        let mut card = Card::initialize(&mut io, INPUT_HZ).unwrap();
        let before = io.mmio_writes;
        assert_eq!(
            card.write_sector(&mut io, 0, &sector(9)),
            Err(WriteError::Unavailable)
        );
        assert_eq!(card.flush(&mut io), Err(WriteError::Unavailable));
        assert_eq!(io.mmio_writes, before);
        let mut out = [0; SECTOR_BYTES];
        card.read_sector(&mut io, 3, &mut out).unwrap();
        assert_eq!(out, sector(3));
    }
}

#[test]
fn writes_exactly_one_sector_after_validating_lba_and_card_state() {
    let mut io = Host::firmware();
    io.sectors = u32::MAX;
    let mut card = Card::initialize(&mut io, INPUT_HZ).unwrap();
    let before = io.mmio_writes;
    let data = sector(29);
    for lba in [u64::from(u32::MAX), u64::MAX] {
        assert_eq!(
            card.write_sector(&mut io, lba, &data),
            Err(WriteError::Io(Error::OutOfRange))
        );
        assert_eq!(io.mmio_writes, before);
    }

    io.commands.clear();
    io.write_busy_us = 3000;
    io.write_statuses = Vec::from([R1_TRANSFER, (7 << 9) | R1_READY]);
    card.write_sector(&mut io, u64::from(u32::MAX - 1), &data)
        .unwrap();
    assert_eq!(
        io.commands
            .iter()
            .map(|&(cmd, arg, _)| (cmd, arg))
            .collect::<Vec<_>>(),
        [
            (13, RCA_ARG),
            (24, u32::MAX - 1),
            (13, RCA_ARG),
            (13, RCA_ARG),
            (13, RCA_ARG)
        ]
    );
    assert_eq!(io.written, [(u32::MAX - 1, data)]);
    assert_eq!(io.words_written, 128);
    assert_eq!(io.partition, BOOT_CONFIG);
    assert_eq!(io.present & (DAT0_HIGH | INHIBIT_DAT), DAT0_HIGH);
    let mut out = [0; SECTOR_BYTES];
    card.read_sector(&mut io, u64::from(u32::MAX - 1), &mut out)
        .unwrap();
    assert_eq!(out, data);
}

#[test]
fn failed_write_reports_phase_and_requires_reinitialization() {
    for (fault, expected, words) in [
        (
            Fault::WriteProtected,
            Error::CardStatus {
                command: 24,
                status: 1 << 26,
            },
            0,
        ),
        (Fault::NoInterrupt(24), Error::Timeout(Wait::Command), 0),
        (Fault::WriteNotReady, Error::Timeout(Wait::WriteBuffer), 0),
        (
            Fault::CrcAfterData,
            Error::Interrupt(TRANSFER_DONE | (1 << 21) | (1 << 15)),
            128,
        ),
        (
            Fault::WriteStatusProtected,
            Error::CardStatus {
                command: 13,
                status: R1_TRANSFER | R1_READY | (1 << 26),
            },
            128,
        ),
        (
            Fault::WriteStaysProgramming,
            Error::Timeout(Wait::CardReady),
            128,
        ),
    ] {
        let mut io = Host::firmware();
        let mut card = Card::initialize(&mut io, INPUT_HZ).unwrap();
        io.fault = fault;
        let data = sector(12);
        let before = io.delay;
        assert_eq!(
            card.write_sector(&mut io, 5, &data),
            Err(WriteError::Io(expected))
        );
        assert_eq!(io.words_written, words);
        assert!(io.delay - before <= u64::from(DATA_TIMEOUT_US));
        assert_eq!(io.events.last(), Some(&Event::Failure(expected)));

        let before = io.mmio_writes;
        io.fault = Fault::None;
        assert_eq!(
            card.write_sector(&mut io, 6, &data),
            Err(WriteError::Unavailable)
        );
        assert_eq!(card.flush(&mut io), Err(WriteError::Unavailable));
        assert_eq!(io.mmio_writes, before);

        let mut card = Card::initialize(&mut io, INPUT_HZ).unwrap();
        card.write_sector(&mut io, 6, &data).unwrap();
    }
}

#[test]
fn write_wait_extends_observed_busy_and_requires_transfer_complete() {
    let mut io = Host::firmware();
    let mut card = Card::initialize(&mut io, INPUT_HZ).unwrap();
    let data = sector(23);
    io.write_busy_us = DATA_TIMEOUT_US + 150_000;
    io.write_irq_delay_us = io.write_busy_us;
    let before = io.delay;
    io.commands.clear();
    card.write_sector(&mut io, 17, &data).unwrap();
    assert_eq!(io.delay - before, u64::from(io.write_busy_us));
    assert_eq!(io.written, [(17, data)]);
    assert_eq!(io.words_written, 128);
    assert_eq!(
        io.commands
            .iter()
            .map(|&(cmd, arg, _)| (cmd, arg))
            .collect::<Vec<_>>(),
        [(13, RCA_ARG), (24, 17), (13, RCA_ARG)]
    );
}

#[test]
fn active_write_with_high_dat0_waits_for_irq_without_refilling_or_retrying() {
    // Live PRESENT_STATE on Xavier boots 158, 159 and 162.
    const IN_FLIGHT: u32 = 0x01fb_01f6;
    for (at, irq, result) in [
        (DATA_TIMEOUT_US + 75_000, TRANSFER_DONE, Ok(())),
        (WRITE_TRANSFER_MAX_US, TRANSFER_DONE, Ok(())),
        (
            DATA_TIMEOUT_US + 50_000,
            TRANSFER_DONE | (1 << 21),
            Err(Error::Interrupt(TRANSFER_DONE | (1 << 21))),
        ),
    ] {
        let mut io = Host::firmware();
        io.enabled = INT_EVENTS | INT_CMD_DAT_ERRORS;
        io.intr = 0;
        io.present = IN_FLIGHT;
        io.write_irq = Some((u64::from(at), irq));
        assert_eq!(wait_write_transfer(&mut io, true), result);
        assert_eq!(io.delay, u64::from(at));
        assert_eq!(io.words_written, 0);
        assert!(io.commands.is_empty());
        assert!(matches!(
            io.events.first(),
            Some(Event::WriteSample(WriteSample {
                point: WritePoint::Delayed,
                present: IN_FLIGHT,
                waited_us: DATA_TIMEOUT_US,
                ..
            }))
        ));
    }
}

#[test]
fn active_transfer_extension_requires_exclusive_write_and_stays_bounded() {
    let sending = INHIBIT_DAT | DAT0_HIGH | DOING_WRITE;
    for (state, limit) in [
        (sending, WRITE_TRANSFER_MAX_US),
        (sending | INHIBIT_CMD, DATA_TIMEOUT_US),
        (sending | DOING_READ, DATA_TIMEOUT_US),
        (sending | BUFFER_WRITE, DATA_TIMEOUT_US),
        (sending | BUFFER_READ, DATA_TIMEOUT_US),
        (sending & !INHIBIT_DAT, DATA_TIMEOUT_US),
        (sending & !DOING_WRITE, DATA_TIMEOUT_US),
    ] {
        let mut io = Host::firmware();
        io.enabled = INT_EVENTS | INT_CMD_DAT_ERRORS;
        io.intr = 0;
        io.present = state;
        io.commands.push((24, 17, 0));
        assert!(matches!(wait_write_transfer(&mut io, false),
            Err(Error::WriteTransferTimeout(WriteTimeout { waited_us, present, .. }))
                if waited_us == limit && present == state));
        assert_eq!(io.delay, u64::from(limit));
        assert_eq!(io.words_written, 0);
        assert_eq!(io.commands.len(), 1);
    }
}

#[test]
fn unobserved_write_completion_fails_with_its_pre_reset_snapshot() {
    for (busy_us, waited_us) in [
        (0, DATA_TIMEOUT_US),
        (DATA_TIMEOUT_US + 100_000, DATA_TIMEOUT_US + 100_000),
        (WRITE_TRANSFER_MAX_US + 10_000, WRITE_TRANSFER_MAX_US),
    ] {
        let mut io = Host::firmware();
        let mut card = Card::initialize(&mut io, INPUT_HZ).unwrap();
        io.fault = Fault::NoTransferDone;
        io.write_busy_us = busy_us;
        let data = sector(12);
        let before = io.delay;
        io.commands.clear();
        io.snapshot_accesses.clear();
        let Err(WriteError::Io(Error::WriteTransferTimeout(snapshot))) =
            card.write_sector(&mut io, 5, &data)
        else {
            panic!("missing write timeout");
        };
        assert_eq!(io.delay - before, u64::from(waited_us));
        assert_eq!(snapshot.waited_us, waited_us);
        assert_eq!(snapshot.interrupt_status, 0);
        assert_eq!(snapshot.interrupt_enable, io.enabled);
        assert_eq!(snapshot.response, io.reply);
        assert_eq!(snapshot.clock, io.clock);
        assert_eq!(snapshot.timeout_control, 0x0e);
        assert_eq!(snapshot.host_control, io.control);
        assert_eq!(snapshot.transfer_mode, 0x02);
        assert_eq!((snapshot.block_size, snapshot.block_count), (512, 1));
        assert_eq!(
            io.snapshot_accesses,
            [HOST_CONTROL, TRANSFER_COMMAND, BLOCK_SIZE_COUNT, RESET],
            "capture live registers before resetting the controller"
        );
        let present = if busy_us > waited_us {
            INHIBIT_DAT
        } else {
            DAT0_HIGH
        };
        assert_eq!(
            snapshot.present & (DAT0_HIGH | INHIBIT_DAT | BUFFER_WRITE),
            present
        );
        assert_eq!(
            io.present & INHIBIT_DAT,
            0,
            "reset must follow the snapshot"
        );
        assert_eq!(io.written, [(5, data)]);
        assert_eq!(io.words_written, 128);
        assert_eq!(
            io.commands
                .iter()
                .map(|&(cmd, arg, _)| (cmd, arg))
                .collect::<Vec<_>>(),
            [(13, RCA_ARG), (24, 5)]
        );
        let before = io.mmio_writes;
        assert_eq!(
            card.write_sector(&mut io, 6, &data),
            Err(WriteError::Unavailable)
        );
        assert_eq!(card.flush(&mut io), Err(WriteError::Unavailable));
        assert_eq!(io.mmio_writes, before);
    }
}

#[test]
fn late_hardware_data_timeout_is_not_ignored_during_extended_busy() {
    let mut io = Host::firmware();
    let mut card = Card::initialize(&mut io, INPUT_HZ).unwrap();
    io.fault = Fault::WriteDataTimeout;
    io.write_busy_us = WRITE_TRANSFER_MAX_US + 10_000;
    io.write_irq_delay_us = DATA_TIMEOUT_US + 100_000;
    let before = io.delay;
    assert_eq!(
        card.write_sector(&mut io, 5, &sector(12)),
        Err(WriteError::Io(Error::Interrupt((1 << 20) | (1 << 15))))
    );
    assert_eq!(io.delay - before, u64::from(io.write_irq_delay_us));
    assert_eq!(io.words_written, 128);
    assert!(!card.writable());
}

#[test]
fn only_enabled_cache_issues_flush_and_waits_through_extended_busy() {
    for cache in [0, 1] {
        let mut io = Host::firmware();
        io.cache_ctrl = cache;
        io.cache_kib = 256;
        io.flush_busy_us = 650_000;
        let mut card = Card::initialize(&mut io, INPUT_HZ).unwrap();
        card.write_sector(&mut io, 5, &sector(12)).unwrap();

        io.commands.clear();
        let before = io.delay;
        card.flush(&mut io).unwrap();
        let expected: &[_] = if cache == 0 {
            &[(13, RCA_ARG)]
        } else {
            &[(13, RCA_ARG), (6, 0x0320_0101), (13, RCA_ARG)]
        };
        assert_eq!(
            io.commands
                .iter()
                .map(|&(cmd, arg, _)| (cmd, arg))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            io.delay - before,
            u64::from(io.flush_busy_us) * u64::from(cache)
        );
        assert_eq!(io.flushes, usize::from(cache));
        assert_eq!((io.cache_ctrl, io.partition), (cache, BOOT_CONFIG));
    }
}

#[test]
fn flush_busy_timeout_and_switch_status_fail_closed() {
    for (fault, busy_us, error) in [
        (
            Fault::None,
            FLUSH_TIMEOUT_US + 10_000,
            Error::Timeout(Wait::Busy),
        ),
        (
            Fault::FlushStatusError,
            1000,
            Error::CardStatus {
                command: 13,
                status: R1_TRANSFER | R1_READY | (1 << 7),
            },
        ),
    ] {
        let mut io = Host::firmware();
        io.cache_ctrl = 1;
        io.cache_kib = 256;
        io.flush_busy_us = busy_us;
        let mut card = Card::initialize(&mut io, INPUT_HZ).unwrap();
        card.write_sector(&mut io, 5, &sector(12)).unwrap();
        io.fault = fault;
        let before = io.delay;
        assert_eq!(card.flush(&mut io), Err(WriteError::Io(error)));
        assert!(io.delay - before <= u64::from(FLUSH_TIMEOUT_US + STATUS_INTERVAL_US));
        assert_eq!(io.events.last(), Some(&Event::Failure(error)));
        let before = io.mmio_writes;
        assert_eq!(card.flush(&mut io), Err(WriteError::Unavailable));
        assert_eq!(
            card.write_sector(&mut io, 6, &sector(12)),
            Err(WriteError::Unavailable)
        );
        assert_eq!(io.mmio_writes, before);
    }
}
