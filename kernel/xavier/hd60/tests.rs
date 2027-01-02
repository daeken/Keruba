use super::{Bus, Card, Command, Dma, Error, Format, Mode};
use std::collections::BTreeMap;

const BAR: usize = 0x4800_0000;
const RING: usize = 0x8200_0000;

#[derive(Debug, PartialEq, Eq)]
enum DmaStep {
    Command(u32),
    Master(bool),
    FrameAck(u8),
    Request,
}
const MODE_1080P60: Mode = Mode {
    width: 1920,
    height: 1080,
    fps: 60,
    yuv: true,
};

/// An endpoint with a virtual clock. It latches the mailbox on the
/// doorbell and delivers I²C data separately from the completion event.
struct FakeBus {
    mailbox: [u32; 24],
    dma_steps: Vec<DmaStep>,
    mastering: bool,
    master_enable_fails: bool,
    lost_completion: Option<u32>,
    start_slot: Option<u8>,
    next_slot: Option<u8>,
    frame_at: Option<(u64, u8)>,
    frame_pending: bool,
    commands: Vec<(u32, [u32; 10])>,
    elapsed_us: u64,
    completion_at: Option<u64>,
    version_at: Option<u64>,
    version_ack_at: Option<u64>,
    version_reply_delay_us: Option<u32>,
    i2c_byte: Option<(u64, u8)>,
    hello_count: u32,
    ready_on_hello: u32,
    firmware: (u32, u32),
    unavailable: bool,
    notify: [u32; 2],
    route: u32,
    outputs: u32,
    reset_held: bool,
    bank: u8,
    regs: BTreeMap<(u8, u8), u8>,
    lock_reads: u32,
    intermittent_lock: bool,
}

impl Default for FakeBus {
    fn default() -> Self {
        Self {
            mailbox: [0; 24],
            dma_steps: Vec::new(),
            mastering: false,
            master_enable_fails: false,
            lost_completion: None,
            start_slot: Some(2),
            next_slot: None,
            frame_at: None,
            frame_pending: false,
            commands: Vec::new(),
            elapsed_us: 0,
            completion_at: None,
            version_at: None,
            version_ack_at: None,
            version_reply_delay_us: Some(0),
            i2c_byte: None,
            hello_count: 0,
            ready_on_hello: 1,
            firmware: (1, 11),
            unavailable: false,
            notify: [0; 2],
            route: 0,
            outputs: 0,
            reset_held: false,
            bank: 2,
            regs: BTreeMap::from([
                // Measured 1080p60: clocks 0x0898, lines 0x0465,
                // H period 0x0945, V period 0x0825, pixels 0x0780.
                ((0, 0x6a), 0x08),
                ((0, 0x6b), 0x98),
                ((0, 0x5b), 0x04),
                ((0, 0x5c), 0x65),
                ((0, 0x57), 0x09),
                ((0, 0x58), 0x45),
                ((0, 0x59), 0x08),
                ((0, 0x5a), 0x25),
                ((2, 0x29), 0x07),
                ((2, 0x28), 0x80),
                ((2, 0x48), 0x20),
            ]),
            lock_reads: 0,
            intermittent_lock: false,
        }
    }
}

impl FakeBus {
    fn receiver_byte(&mut self, reg: u8) -> u8 {
        if self.reset_held {
            return 0; // The endpoint translates a receiver NAK to zero.
        }
        if (self.bank, reg) == (0, 0x55) {
            self.lock_reads += 1;
            let locked =
                self.route & 7 == 0 && !(self.intermittent_lock && self.lock_reads % 2 == 0);
            return if locked { 0x1c } else { 0 };
        }
        self.regs.get(&(self.bank, reg)).copied().unwrap_or(0)
    }

    fn frame(&mut self, slot: u8) {
        assert!(self.mastering);
        assert!(!self.frame_pending, "previous frame was not acknowledged");
        self.frame_pending = true;
        self.mailbox[0x40 / 4] = 0x2345_6780 | u32::from(slot);
        self.mailbox[0x30 / 4] |= 1;
    }

    fn post(&mut self) {
        assert_eq!(self.mailbox[0x30 / 4], 0, "previous event still pending");
        assert!(
            self.completion_at.is_none(),
            "previous command still pending"
        );
        let opcode = self.mailbox[1];
        let words: [u32; 10] = self.mailbox[2..12].try_into().unwrap();
        self.commands.push((opcode, words));
        let mut completion_at = self.elapsed_us + 1000;
        match opcode {
            // Synthetic wide request for the transport test. Leave argument
            // ten in the shared word even after the eventual completion.
            0x01 if words[9] != 0 => {
                self.completion_at = Some(self.elapsed_us + 8000);
                return;
            }
            0x01 => {
                assert_eq!(self.notify, [BAR as u32 + 4, BAR as u32 + 0x5f]);
                self.hello_count += 1;
                if self.hello_count < self.ready_on_hello {
                    return;
                }
                self.mailbox[11] = 0xdddd_dddd;
            }
            0x02 | 0x03 => {
                assert!(!self.mastering, "ring registered with mastering enabled");
                self.dma_steps.push(DmaStep::Command(opcode));
            }
            0x06 | 0x07 | 0x29 | 0x2a | 0x31 => {
                assert!(self.mastering, "stream command before DMA enable");
                self.dma_steps.push(DmaStep::Command(opcode));
                if opcode == 0x06 {
                    self.frame_at = self.start_slot.map(|slot| (completion_at, slot));
                    completion_at += 1000;
                }
            }
            0x0a => {
                self.mailbox[11] = 0xbbbb_bbbb;
                self.version_ack_at = self
                    .version_reply_delay_us
                    .map(|delay| completion_at + u64::from(delay));
                self.version_at = Some(completion_at + 20_000);
            }
            0x17 => {
                assert_eq!(words[1], 0, "direction must set the pin as output");
                self.outputs |= words[0];
            }
            0x15 => {
                let [mask, levels, ..] = words;
                assert_eq!(self.outputs & mask, mask, "pin must be an output");
                if mask == 1 << 9 {
                    self.reset_held = levels & mask == 0;
                    if self.reset_held {
                        self.bank = 0;
                    }
                }
            }
            0x1a => {
                assert_eq!(words[0], 0x9c);
                self.i2c_byte = Some((completion_at + 1100, self.receiver_byte(words[1] as u8)));
            }
            0x1b => {
                assert_eq!(words[0], 0x9c);
                if !self.reset_held {
                    let (reg, value) = (words[1] as u8, words[2] as u8);
                    if reg == 0 {
                        self.bank = value;
                    } else {
                        self.regs.insert((self.bank, reg), value);
                    }
                }
            }
            other => panic!("unexpected mailbox opcode {other:#04x}"),
        }
        if self.lost_completion != Some(opcode) {
            self.completion_at = Some(completion_at);
        }
    }
}

impl Bus for FakeBus {
    fn read(&mut self, offset: usize) -> u32 {
        if self.unavailable {
            return u32::MAX;
        }
        assert_eq!(offset % 4, 0);
        self.mailbox[offset / 4]
    }

    fn write(&mut self, offset: usize, value: u32) {
        assert_eq!(offset % 4, 0);
        self.mailbox[offset / 4] = value;
        match (offset, value) {
            (0, 0x800) => self.post(),
            (0, 0x400) if self.frame_pending => {
                assert_eq!(self.mailbox[0x30 / 4], 0);
                let slot = (self.mailbox[0x40 / 4] & 15) as u8;
                self.dma_steps.push(DmaStep::FrameAck(slot));
                // After acknowledgement the old payload is no longer valid.
                self.mailbox[0x40 / 4] = u32::MAX;
                self.frame_pending = false;
            }
            _ => (),
        }
    }

    fn controller(&mut self, offset: usize) -> u32 {
        assert_eq!(offset, 0x40);
        self.route
    }

    fn configure(&mut self, offset: usize, value: u32) {
        match offset {
            0x30 => self.notify[0] = value,
            0x38 => self.notify[1] = value,
            0x40 => self.route = value,
            0xdc => assert_eq!(value, 2),
            other => panic!("unexpected BAR5 write to {other:#04x}"),
        }
    }

    fn barrier(&mut self) {}

    fn delay_us(&mut self, us: u32) {
        self.elapsed_us += u64::from(us);
        assert!(self.elapsed_us < 20_000_000, "unbounded MMIO wait");
        if let Some((_, slot)) = self.frame_at.filter(|(at, _)| self.elapsed_us >= *at) {
            self.frame_at = None;
            self.frame(slot);
        }
        if self.completion_at.is_some_and(|at| self.elapsed_us >= at) {
            self.mailbox[0x30 / 4] |= 1 << 11;
            self.completion_at = None;
        }
        if self.version_at.is_some_and(|at| self.elapsed_us >= at) {
            (self.mailbox[2], self.mailbox[3]) = self.firmware;
            self.version_at = None;
        }
        if self.version_ack_at.is_some_and(|at| self.elapsed_us >= at) {
            self.mailbox[11] = 0xaaaa_aaaa;
            self.version_ack_at = None;
        }
        if let Some((_, byte)) = self.i2c_byte.filter(|(at, _)| self.elapsed_us >= *at) {
            let word = &mut self.mailbox[0x10 / 4];
            *word = (*word & !0xff) | u32::from(byte);
            self.i2c_byte = None;
        }
    }

    fn trace(&mut self, _: &'static str, _: u32, _: u32, _: u32) {}
}

impl Dma for FakeBus {
    fn master(&mut self, enabled: bool) -> bool {
        self.dma_steps.push(DmaStep::Master(enabled));
        if enabled && self.master_enable_fails {
            return false;
        }
        self.mastering = enabled;
        true
    }

    fn request_preview(&mut self) {
        assert!(self.mastering);
        self.dma_steps.push(DmaStep::Request);
        if let Some(slot) = self.next_slot.take() {
            self.frame(slot);
        }
    }
}

fn prepared(bus: &mut FakeBus) -> Card<'_, FakeBus> {
    let mut card = Card::connect(bus, BAR).unwrap();
    assert_eq!(card.prepare(MODE_1080P60, RING), Ok(Format::FullHd));
    card
}

#[test]
fn connects_after_delayed_readiness_and_reads_running_version() {
    let mut bus = FakeBus {
        ready_on_hello: 3,
        ..FakeBus::default()
    };
    assert!(Card::connect(&mut bus, BAR).is_ok());
    let opcodes: Vec<_> = bus.commands.iter().map(|(op, _)| *op).collect();
    assert_eq!(opcodes, [0x01, 0x01, 0x01, 0x0a]);
    assert_eq!(bus.mailbox[0x30 / 4], 0);
}

#[test]
fn readiness_retry_budget_is_bounded() {
    let mut bus = FakeBus {
        ready_on_hello: u32::MAX,
        ..FakeBus::default()
    };
    assert_eq!(
        Card::connect(&mut bus, BAR).err(),
        Some(Error::Timeout(1, 0))
    );
    assert_eq!(bus.hello_count, 32);
    assert!((16_000_000..17_000_000).contains(&bus.elapsed_us));
}

#[test]
fn refuses_an_unrecognized_firmware_version() {
    let mut bus = FakeBus {
        firmware: (1, 12),
        ..FakeBus::default()
    };
    assert_eq!(
        Card::connect(&mut bus, BAR).err(),
        Some(Error::Version(1, 12))
    );
}

#[test]
fn refuses_an_all_ones_mailbox_without_posting_a_command() {
    let mut bus = FakeBus {
        unavailable: true,
        ..FakeBus::default()
    };
    assert_eq!(Card::connect(&mut bus, BAR).err(), Some(Error::Offline));
    assert!(bus.commands.is_empty());
}

#[test]
fn locks_the_warm_receiver_in_1080p60_without_resetting_it() {
    let mut bus = FakeBus::default();
    assert_eq!(
        Card::connect(&mut bus, BAR).unwrap().lock(),
        Ok(MODE_1080P60)
    );
    assert!(
        bus.commands
            .iter()
            .all(|&(opcode, _)| opcode != 0x15 && opcode != 0x17)
    );
    assert_eq!(bus.lock_reads, 4); // Two complete, still-locked timing samples.
}

#[test]
fn restores_the_hdmi_route_and_releases_cold_receiver_reset() {
    let mut bus = FakeBus {
        route: 0x83,
        reset_held: true,
        ..FakeBus::default()
    };
    assert_eq!(
        Card::connect(&mut bus, BAR).unwrap().lock(),
        Ok(MODE_1080P60)
    );
    let reset_levels: Vec<_> = bus
        .commands
        .iter()
        .filter(|(opcode, words)| *opcode == 0x15 && words[0] == 1 << 9)
        .map(|(_, words)| words[1] != 0)
        .collect();
    assert_eq!(reset_levels, [true, false, true]);
    assert_eq!(bus.route, 0x80);
}

#[test]
fn rejects_a_signal_that_loses_lock_during_measurement() {
    let mut bus = FakeBus {
        intermittent_lock: true,
        ..FakeBus::default()
    };
    assert!(matches!(
        Card::connect(&mut bus, BAR).unwrap().lock(),
        Err(Error::Signal(_))
    ));
    assert!(bus.lock_reads > 4);
}

#[test]
fn rejects_divergent_horizontal_and_vertical_refresh_estimates() {
    let mut bus = FakeBus::default();
    // Change only the horizontal counter to 0x0980 (~58.4 Hz).
    bus.regs.insert((0, 0x58), 0x80);
    assert_eq!(
        Card::connect(&mut bus, BAR).unwrap().lock(),
        Err(Error::Signal(0x1c))
    );
}

#[test]
fn retries_the_i2c_byte_when_its_value_equals_the_first_sentinel() {
    let mut bus = FakeBus::default();
    bus.regs.insert((0, 0x54), 0x69);
    assert_eq!(
        Card::connect(&mut bus, BAR).unwrap().lock(),
        Ok(MODE_1080P60)
    );
    let seeds: Vec<_> = bus
        .commands
        .iter()
        .filter(|(opcode, words)| *opcode == 0x1a && words[1] == 0x54)
        .map(|(_, words)| words[2])
        .collect();
    assert_eq!(seeds, [0x69, 0x96]);
    assert_eq!(bus.regs[&(0, 0x54)], 0x69);
}

#[test]
fn version_waits_for_the_success_stamp_after_an_intermediate_reply() {
    let mut bus = FakeBus {
        version_reply_delay_us: Some(60_000),
        ..FakeBus::default()
    };
    assert!(Card::connect(&mut bus, BAR).is_ok());
    assert_eq!(bus.mailbox[0x2c / 4], 0xaaaa_aaaa);
    assert!(bus.version_ack_at.is_none());
}

#[test]
fn matching_version_fields_without_a_success_stamp_time_out() {
    let mut bus = FakeBus {
        version_reply_delay_us: None,
        ..FakeBus::default()
    };
    assert_eq!(
        Card::connect(&mut bus, BAR).err(),
        Some(Error::Timeout(0x0a, 0xbbbb_bbbb))
    );
    assert_eq!((bus.mailbox[2], bus.mailbox[3]), (1, 11));
}

#[test]
fn tenth_argument_cannot_complete_the_mailbox_before_its_event() {
    let mut bus = FakeBus::default();
    let mut card = Card::connect(&mut bus, BAR).unwrap();
    let mut words = [0x1234_5678; 10];
    words[9] = 0xaaaa_aaaa;
    let before = card.bus.elapsed_us;
    assert_eq!(card.transact(Command::Hello, &words, 10), Ok(0xaaaa_aaaa));
    assert!(card.bus.elapsed_us - before >= 8000);
    assert!(card.bus.completion_at.is_none());
    assert_eq!(card.bus.mailbox[0x30 / 4], 0);
    assert_eq!(card.bus.commands.last().unwrap().1, words);
}

#[test]
fn raw_payload_and_header_cover_one_frame_and_exclude_dma_padding() {
    use super::{DMA_BYTES, Format, SLOT_BYTES, SLOTS};
    assert_eq!(SLOTS, 4);
    assert_eq!(SLOT_BYTES, 0x466000);
    assert_eq!(DMA_BYTES, 4 * 0x466000 + 8 * 4 * 8192);
    for (frame, width, height) in [(Format::Hd, 1280, 720), (Format::FullHd, 1920, 1080)] {
        assert_eq!(frame.bytes(), width * height * 3 / 2);
        assert!(frame.bytes() < SLOT_BYTES);
        let expected = format!(
            "YUV4MPEG2 W{width} H{height} F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n"
        );
        assert_eq!(frame.header(), expected.as_bytes());
    }
}

#[test]
fn registers_buffers_before_mastering_and_keeps_the_preview_during_start() {
    use DmaStep::*;
    let mut bus = FakeBus::default();
    let mut card = prepared(&mut bus);
    assert_eq!(card.start(MODE_1080P60), Ok(()));
    assert!(card.bus.mastering);
    assert_eq!(card.completed(), Ok(Some(2)));
    assert_eq!(card.completed(), Ok(None));
    assert_eq!(card.stop(), Ok(()));
    assert!(!bus.mastering);
    let mut expected = vec![Command(2)];
    expected.extend((0..8).map(|_| Command(3)));
    expected.extend([
        Master(true),
        Command(0x29),
        Command(0x2a),
        Command(0x31),
        Command(6),
        FrameAck(2),
        Command(7),
        Master(false),
    ]);
    assert_eq!(bus.dma_steps, expected);
}

#[test]
fn request_discards_the_stale_event_and_delivers_each_new_slot_once() {
    use DmaStep::*;
    let mut bus = FakeBus::default();
    let mut card = prepared(&mut bus);
    card.start(MODE_1080P60).unwrap();
    for slot in [0, 1, 2, 3] {
        card.bus.frame(3);
        card.bus.next_slot = Some(slot);
        card.request().unwrap();
        assert_eq!(card.completed(), Ok(Some(usize::from(slot))));
        assert_eq!(card.completed(), Ok(None));
        assert!(
            card.bus
                .dma_steps
                .ends_with(&[FrameAck(3), Request, FrameAck(slot)])
        );
    }
    card.request().unwrap();
    assert_eq!(card.completed(), Ok(None));
    card.bus.frame(15);
    assert_eq!(card.completed(), Err(Error::Slot(15)));
    assert_eq!(card.completed(), Ok(None));
    assert_eq!(card.stop(), Ok(()));
}

#[test]
fn preview_can_arrive_even_when_start_has_no_command_completion() {
    let mut bus = FakeBus {
        lost_completion: Some(0x06),
        ..FakeBus::default()
    };
    let mut card = prepared(&mut bus);
    assert_eq!(card.start(MODE_1080P60), Ok(()));
    assert_eq!(card.completed(), Ok(Some(2)));
    assert_eq!(card.stop(), Ok(()));
}

#[test]
fn lost_stop_completion_still_disables_mastering() {
    use DmaStep::*;
    let mut bus = FakeBus {
        lost_completion: Some(0x07),
        ..FakeBus::default()
    };
    let mut card = prepared(&mut bus);
    card.start(MODE_1080P60).unwrap();
    let before = card.bus.elapsed_us;
    assert_eq!(card.stop(), Err(Error::Timeout(7, 0)));
    assert!((3_000_000..3_200_000).contains(&(bus.elapsed_us - before)));
    assert!(!bus.mastering);
    assert!(bus.dma_steps.ends_with(&[Command(7), Master(false)]));
}

#[test]
fn failed_starts_unwind_mastering_even_if_stop_cannot_complete() {
    use DmaStep::*;
    for (start_slot, lost_completion, error) in [
        (Some(2), Some(0x29), Error::Timeout(0x29, 0)),
        (None, None, Error::NoFrame(1 << 11)),
        (None, Some(0x07), Error::Timeout(7, 0)),
    ] {
        let mut bus = FakeBus {
            start_slot,
            lost_completion,
            ..FakeBus::default()
        };
        assert_eq!(prepared(&mut bus).start(MODE_1080P60), Err(error));
        assert!(!bus.mastering);
        assert!(bus.dma_steps.ends_with(&[Command(7), Master(false)]));
    }

    let mut bus = FakeBus {
        master_enable_fails: true,
        ..FakeBus::default()
    };
    assert_eq!(prepared(&mut bus).start(MODE_1080P60), Err(Error::Master));
    assert!(!bus.mastering);
    assert!(bus.dma_steps.ends_with(&[Master(true), Master(false)]));
}
