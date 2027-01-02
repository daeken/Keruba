use super::*;

#[derive(Default)]
struct Bank {
    locked: bool,
    deny: bool,
    busy: bool,
    events: u32,
    mode: u32,
    enable: u32,
    irq: u32,
    writes: Vec<(usize, u32)>,
    commands: Vec<u32>,
    delay: u32,
    block: u32,
    alarm_at: Option<u32>,
    stuck: Option<u32>,
    suppress: bool,
    ignore_ack: bool,
    repeat: bool,
    blank: bool,
}

impl Io for Bank {
    fn read(&mut self, reg: usize) -> u32 {
        if reg == MUTEX {
            assert!(!self.locked);
            self.locked = !self.deny;
            return u32::from(self.locked);
        }
        assert!(self.locked);
        match reg {
            STATUS if self.busy => BUSY,
            STATUS if self.mode == 2 => SECURE,
            STATUS => 0,
            EVENTS => self.events,
            ALARMS => u32::from(self.alarm_at == Some(self.block)),
            ENABLE => self.enable,
            IRQ_ENABLE => self.irq,
            IRQ_STATUS if self.events != 0 && !self.suppress => PENDING,
            IRQ_STATUS => 0,
            p if (DATA..DATA + 16).contains(&p) && (p - DATA) % 4 == 0 => {
                assert_eq!(self.commands.last(), Some(&6));
                if self.blank {
                    0
                } else {
                    (self.block << 24) | 0x0003_0201 | ((p - DATA) as u32) << 16
                }
            }
            _ => panic!("unexpected register"),
        }
    }

    fn write(&mut self, reg: usize, value: u32) {
        assert!(self.locked);
        self.writes.push((reg, value));
        match reg {
            WATCHDOG => assert_eq!(value, 0x60_0000),
            ACTION => assert_eq!(value, 2),
            SMODE => self.mode = value,
            MODE => assert_eq!(value, 1),
            ENABLE => self.enable = value,
            IRQ_ENABLE => self.irq = value,
            COMMAND => {
                assert_eq!(self.events, 0);
                assert_ne!(self.irq & PENDING, 0);
                self.commands.push(value);
                if value == 6 && !self.repeat {
                    self.block += 1;
                }
                if self.stuck != Some(value) {
                    self.events = if value == 15 { 1 } else { 16 };
                }
            }
            EVENTS => {
                if !self.ignore_ack {
                    self.events &= !value;
                }
            }
            MUTEX => {
                assert_eq!(value, 1);
                self.locked = false;
            }
            _ => panic!("unexpected register"),
        }
    }
    fn barrier(&mut self) {}
    fn delay_us(&mut self, us: u32) {
        self.delay += us;
    }
}

#[test]
fn stale_events_clear_and_short_reads_copy_only_requested_bytes() {
    let mut hw = Bank {
        events: 16,
        enable: 3,
        irq: 1,
        ..Bank::default()
    };
    let mut source = Generator::default();
    source.fill(&mut hw, &mut []).unwrap();
    assert!(hw.writes.is_empty());
    let mut out = [0xee; 23];
    source.fill(&mut hw, &mut out[1..21]).unwrap();
    assert_eq!(&out[..5], &[0xee, 1, 2, 3, 1]);
    assert_eq!(&out[17..], &[1, 2, 3, 2, 0xee, 0xee]);
    assert_eq!(hw.commands, [1, 3, 6, 7, 1, 4, 6, 7, 15]);
    assert_eq!(hw.writes.iter().filter(|w| **w == (SMODE, 2)).count(), 2);
    assert_eq!((hw.enable, hw.irq, hw.events, hw.locked), (3, 1, 0, false));
    source.stop();
    assert_eq!(source.fill(&mut hw, &mut out), Err(Error::Stopped));
    assert_eq!(out, [0; 23]);
}

fn failure(mut hw: Bank, expected: Error) -> Bank {
    let mut source = Generator::default();
    let mut out = [42; BATCH + 15];
    assert_eq!(source.fill(&mut hw, &mut out), Err(expected));
    assert_eq!(out, [0; BATCH + 15]);
    assert!(!hw.locked);
    let writes = hw.writes.len();
    assert_eq!(source.fill(&mut hw, &mut out), Err(Error::Stopped));
    assert_eq!(hw.writes.len(), writes);
    assert!(hw.delay <= LIMIT_US * 2);
    hw
}

#[test]
fn never_touch_hardware_without_ownership_or_continue_after_timeout() {
    let denied = failure(
        Bank {
            deny: true,
            ..Bank::default()
        },
        Error::Mutex,
    );
    assert!(denied.writes.is_empty());
    assert_eq!(denied.delay, LIMIT_US);
    let busy = failure(
        Bank {
            busy: true,
            ..Bank::default()
        },
        Error::Busy,
    );
    assert!(busy.commands.is_empty());
    let stale = failure(
        Bank {
            events: 16,
            ignore_ack: true,
            ..Bank::default()
        },
        Error::Stale,
    );
    assert!(stale.commands.is_empty());
    failure(
        Bank {
            suppress: true,
            ..Bank::default()
        },
        Error::Pending(Command::Noise),
    );
    failure(
        Bank {
            ignore_ack: true,
            ..Bank::default()
        },
        Error::Ack(Command::Noise),
    );
    for cmd in [
        Command::Noise,
        Command::Create,
        Command::Generate,
        Command::Renew,
        Command::Advance,
        Command::Zeroize,
    ] {
        let hw = failure(
            Bank {
                stuck: Some(cmd as u32),
                ..Bank::default()
            },
            Error::Event(cmd),
        );
        assert_eq!(hw.commands.last(), Some(&15));
    }
}

#[test]
fn alarms_repeated_samples_and_second_batch_failures_discard_all_output() {
    let alarm = failure(
        Bank {
            alarm_at: Some(0),
            ..Bank::default()
        },
        Error::Alarm,
    );
    assert!(alarm.commands.is_empty());
    let late = failure(
        Bank {
            alarm_at: Some(9),
            ..Bank::default()
        },
        Error::Alarm,
    );
    assert_eq!(late.writes.iter().filter(|w| **w == (MUTEX, 1)).count(), 2);
    assert_eq!(late.commands.last(), Some(&15));
    failure(
        Bank {
            blank: true,
            ..Bank::default()
        },
        Error::Sample,
    );
    failure(
        Bank {
            repeat: true,
            ..Bank::default()
        },
        Error::Sample,
    );
    let mut hw = Bank {
        repeat: true,
        ..Bank::default()
    };
    let mut source = Generator::default();
    let mut out = [0; 3];
    source.fill(&mut hw, &mut out).unwrap();
    assert_eq!(source.fill(&mut hw, &mut out), Err(Error::Sample));
    assert_eq!(out, [0; 3]);
}
