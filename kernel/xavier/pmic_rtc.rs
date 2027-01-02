//! One boot-time calendar sample from MAX20024's MAX77620-compatible RTC.
//! The RTC has its own I²C address. Only the RTC read-buffer latch is
//! triggered. No clock, regulator, alarm or calendar register is set.
//!
//! Register and transport references:
//! https://github.com/torvalds/linux/blob/master/drivers/rtc/rtc-max77686.c
//! https://github.com/torvalds/linux/blob/master/include/soc/tegra/bpmp-abi.h

use super::{Channel, Error, Io};

const I2C: u32 = 21;
const TRANSFER: u32 = 1;
const POWER_BUS: u32 = 5;
const RTC: u8 = 0x68;
const CONTROL: u8 = 3;
const UPDATE: u8 = 4;
const LATCH: u8 = 0x10;
const SECONDS: u8 = 7;

impl Channel {
    // MRQ_I2C carries packed little-endian segments: addr, flags and len
    // are u16, followed by the payload for writes. The one-byte register
    // pointer is followed immediately by a repeated-start read.
    fn rtc_bytes(&mut self, hw: &mut impl Io, (reg, count): (u8, u8)) -> Result<[u8; 8], Error> {
        let segments = [RTC, 0, 0, 0, 1, 0, reg, RTC, 0, 1, 0, count, 0, 0, 0, 0];
        let mut request = [TRANSFER, POWER_BUS, 13, 0, 0, 0, 0];
        for (word, bytes) in request[3..].iter_mut().zip(segments.chunks_exact(4)) {
            *word = u32::from_le_bytes(bytes.try_into().unwrap());
        }
        let [n, lo, hi] = self.exchange(hw, I2C, &request)?;
        if n != u32::from(count) {
            return Err(Error::Reply);
        }
        Ok((u64::from(lo) | (u64::from(hi) << 32)).to_le_bytes())
    }

    pub fn calendar(&mut self, hw: &mut impl Io) -> Result<[u8; 7], Error> {
        // Require binary 24-hour mode as left by the vendor OS. Never
        // change the representation of an existing clock.
        let control = self.rtc_bytes(hw, (CONTROL, 1))?[0];
        if control & 3 != 2 {
            return Err(Error::Reply);
        }
        let request = [
            TRANSFER,
            POWER_BUS,
            8,
            u32::from(RTC),
            u32::from_le_bytes([2, 0, UPDATE, LATCH]),
        ];
        let [n] = self.exchange(hw, I2C, &request)?;
        if n != 0 {
            return Err(Error::Reply);
        }
        hw.delay_us(16_000);
        let data = self.rtc_bytes(hw, (SECONDS, 7))?;
        Ok(data[..7].try_into().unwrap())
    }
}
