//! MST3367 input on the card's local I²C bus. Leave the existing EDID
//! alone. A warm link can remain active throughout the PCI handoff.
use super::{Bus, Card, Command, DATA, Error, Result};

const RECEIVER: u32 = 0x9c;
const LOCK: u8 = 0x1c;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub width: u16,
    pub height: u16,
    pub fps: u8,
    pub yuv: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Sample {
    clocks: u16,
    lines: u16,
    pixels: u16,
    h_ticks: u16,
    v_ticks: u16,
    interlaced: bool,
    colour: u8,
}

impl Sample {
    fn mode(&self) -> Option<Mode> {
        if self.h_ticks == 0 || self.v_ticks == 0 || self.interlaced || self.colour >= 3 {
            return None;
        }
        // The horizontal counter uses 160 MHz, the vertical counter
        // 125 kHz. Check the two independent estimates of refresh rate.
        let (width, height, clocks, lines) = match self.pixels {
            1919..=1920 => (1920, 1080, 2200, 1125),
            1279..=1280 => (1280, 720, 1650, 750),
            _ => return None,
        };
        if self.lines.abs_diff(lines) > 2 || self.clocks.abs_diff(clocks) > 4 {
            return None;
        }
        let vertical = 1_250_000 / u32::from(self.v_ticks);
        let horizontal = 1_600_000_000u32
            .checked_div(u32::from(self.h_ticks))?
            .checked_div(u32::from(self.lines))?;
        (vertical.abs_diff(600) <= 4 && horizontal.abs_diff(vertical) <= 5).then_some(Mode {
            width,
            height,
            fps: 60,
            yuv: self.colour != 0,
        })
    }
}

impl<B: Bus> Card<'_, B> {
    fn gpio(&mut self, pin: u8, high: bool) -> Result<()> {
        let mask = 1u32 << pin;
        self.transact(Command::Gpio, &[mask, if high { mask } else { 0 }], 500)?;
        Ok(())
    }
    fn wr(&mut self, reg: u8, value: u8) -> Result<()> {
        self.transact(
            Command::Write,
            &[RECEIVER, u32::from(reg), u32::from(value)],
            500,
        )?;
        Ok(())
    }
    fn select(&mut self, bank: u8) -> Result<()> {
        if self.bank != Some(bank) {
            self.wr(0, bank)?;
            self.bank = Some(bank);
        }
        Ok(())
    }
    fn rd(&mut self, reg: u8) -> Result<u8> {
        // The data byte may trail the completion event. Change the
        // initial byte once in case it happens to equal the reply.
        for sentinel in [0x69u8, 0x96] {
            self.transact(
                Command::Read,
                &[RECEIVER, u32::from(reg), u32::from(sentinel)],
                500,
            )?;
            for _ in 0..60 {
                let value = self.bus.read(DATA + 8);
                if value == u32::MAX {
                    return Err(Error::Offline);
                }
                if value as u8 != sentinel {
                    return Ok(value as u8);
                }
                self.bus.delay_us(500);
            }
        }
        Err(Error::Receiver(reg))
    }

    fn update(&mut self, reg: u8, clear: u8, set: u8) -> Result<()> {
        let value = self.rd(reg)?;
        self.wr(reg, (value & !clear) | set)
    }

    fn pair(&mut self, hi: u8, lo: u8, mask: u8) -> Result<u16> {
        Ok(u16::from_be_bytes([self.rd(hi)? & mask, self.rd(lo)?]))
    }

    fn measure(&mut self) -> Result<Option<Mode>> {
        self.select(0)?;
        let counters = (self.pair(0x6a, 0x6b, 15)?, self.pair(0x5b, 0x5c, 7)?);
        let h_ticks = self.pair(0x57, 0x58, 63)?;
        let v_ticks = self.pair(0x59, 0x5a, 63)?;
        let interlaced = self.rd(0x5f)? & 8 != 0;
        self.select(2)?;
        let pixels = self.pair(0x29, 0x28, 31)?;
        let colour = (self.rd(0x48)? >> 5) & 3;
        self.select(0)?;
        if self.rd(0x55)? & LOCK != LOCK {
            return Ok(None);
        }
        let sample = Sample {
            clocks: counters.0,
            lines: counters.1,
            pixels,
            h_ticks,
            v_ticks,
            interlaced,
            colour,
        };
        self.bus.trace(
            "timing",
            u32::from(counters.0) << 16 | u32::from(counters.1),
            u32::from(h_ticks) << 16 | u32::from(v_ticks),
            u32::from(pixels) << 16 | u32::from(colour),
        );
        Ok(sample.mode())
    }

    fn reset_receiver(&mut self) -> Result<()> {
        self.bank = None;
        let route = self.bus.controller(0x40);
        if route == u32::MAX {
            return Err(Error::Offline);
        }
        if route & 7 != 0 {
            self.bus.configure(0x40, route & !7);
            self.bus.barrier();
        }
        for pin in [1, 3, 8, 9] {
            self.transact(Command::Direction, &[1 << pin, 0], 500)?;
        }
        self.gpio(3, true)?;
        for level in [true, false, true] {
            self.gpio(9, level)?;
            self.bus.delay_us(50_000);
        }
        self.gpio(8, false)?;
        self.bus.delay_us(50_000);
        self.select(0)?;
        self.wr(0x13, 8)?;
        self.wr(0x41, 0x6f)?;
        for (reg, value) in [(0x64, 2), (0x65, 255), (0x66, 0), (0x67, 2)] {
            self.wr(reg, value)?;
        }
        self.select(1)?;
        self.wr(0x0f, 2)?;
        self.wr(0x16, 0x30)?;
        self.wr(0x17, 2)?;
        self.wr(0x18, 2)?;
        self.wr(0x19, 2)?;
        self.wr(0x1a, 0x50)?;
        let equalizer = self.rd(0x2a)?;
        self.wr(0x2a, equalizer | 7)?;
        self.select(2)?;
        self.wr(8, 3)?;
        self.wr(7, 0xf4)?;
        self.wr(7, 4)?;
        self.select(0)?;
        self.wr(0x51, 0x89)?;
        self.wr(0xb7, 0)?;
        self.gpio(1, false)?;
        self.bus.delay_us(300_000);
        Ok(())
    }

    pub fn lock(&mut self) -> Result<Mode> {
        let mut status = 0;
        for attempt in 0..2 {
            if attempt != 0 {
                self.reset_receiver()?;
            }
            let mut last = None;
            self.select(0)?;
            self.wr(0xe2, 0x80)?;
            self.wr(0x73, 0x90)?;
            self.wr(0xb5, 0x0c)?;
            self.update(0x54, 0x10, 0)?;
            self.bus.delay_us(50_000);
            for i in 0..if attempt == 0 { 4 } else { 20 } {
                status = self.rd(0x55)?;
                if i % 10 == 0 {
                    self.bus.trace("link", attempt, i, status.into());
                }
                if status & LOCK == LOCK {
                    let mode = self.measure()?;
                    if let Some(mode) = mode.filter(|m| Some(*m) == last) {
                        self.bus.trace(
                            "locked",
                            mode.width.into(),
                            mode.height.into(),
                            mode.fps.into(),
                        );
                        return Ok(mode);
                    }
                    last = mode;
                } else {
                    last = None;
                }
                self.bus.delay_us(75_000);
            }
        }
        Err(Error::Signal(status))
    }
}
