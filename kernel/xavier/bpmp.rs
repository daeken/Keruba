//! Polled CCPLEX to BPMP messages on the Tegra194 boot processor.
//! Channel 3 has one 128-byte frame per direction. The first cache line
//! belongs to the sender and the second to the receiver. Only the boot CPU
//! may operate this channel during the handoff.
const TX: usize = 0x4004_e000 + 3 * 256;
const RX: usize = 0x4004_f000 + 3 * 256;
const HSP: usize = 0x03c0_0000;
const STATE: usize = 4;
const CONSUMER: usize = 64;
const FRAME: usize = 128;
#[cfg(any(test, feature = "xavier-storage"))]
#[path = "pmic_rtc.rs"]
mod pmic_rtc;
const SYNC: u32 = 1;
const ACK: u32 = 2;

pub trait Io {
    fn read(&mut self, pa: usize) -> u32;
    fn write(&mut self, pa: usize, value: u32);
    fn barrier(&mut self);
    fn delay_us(&mut self, us: u32);
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Doorbell,
    Sync,
    Busy,
    Timeout,
    Reply,
    Firmware(i32),
}

// Doorbell 3 is the BPMP receiver. The block follows all of HSP's
// shared mailboxes, shared semaphores and arbitrated semaphores.
fn doorbell(dim: u32) -> Option<usize> {
    let sm = dim & 15;
    let ss = (dim >> 4) & 15;
    let arb = (dim >> 8) & 15;
    let count = (dim >> 12) & 15;
    let block = 1 + sm / 2 + ss + arb;
    (sm.is_multiple_of(2) && count > 3 && block < 10)
        .then_some(HSP + (block as usize * 65536) + 3 * 256)
}

#[cfg(any(test, feature = "xavier-gpu"))]
pub const GPU_POWER: u16 = 27;
pub const C0_CLOCK: u16 = 220;
pub const C0_POWER: u16 = 21;
#[cfg(any(test, feature = "xavier-capture"))]
pub const C5_CLOCK: u16 = 225;
#[cfg(any(test, feature = "xavier-capture"))]
pub const C5_POWER: u16 = 17;

#[derive(Clone, Copy)]
pub enum Reset {
    #[cfg(any(test, feature = "xavier-ethernet"))]
    Eqos = 17,
    Core = 116,
    Apb = 121,
    #[cfg(any(test, feature = "xavier-capture"))]
    C5Core = 129,
    #[cfg(any(test, feature = "xavier-capture"))]
    C5Apb = 130,
}

#[cfg(any(test, feature = "xavier-ethernet"))]
#[derive(Clone, Copy)]
#[repr(u16)]
pub enum EthernetClock {
    Axi = 32,
    Ptp = 33,
    Rx = 34,
    Tx = 35,
}

pub struct Channel {
    trigger: usize,
    ready: bool,
}

impl Channel {
    fn ring(&self, hw: &mut impl Io) {
        hw.barrier();
        hw.write(self.trigger, 1);
        hw.barrier();
    }

    pub fn open(hw: &mut impl Io) -> Result<Self, Error> {
        let trigger = doorbell(hw.read(HSP + 0x380)).ok_or(Error::Doorbell)?;
        if hw.read(trigger + 4) & (1 << 17) == 0 {
            return Err(Error::Doorbell);
        }
        let mut channel = Self {
            trigger,
            ready: false,
        };
        hw.write(TX + STATE, SYNC);
        channel.ring(hw);
        for _ in 0..20000 {
            let peer = hw.read(RX + STATE);
            let own = hw.read(TX + STATE);
            match (own, peer) {
                (0, 0) => {
                    hw.barrier();
                    channel.ready = true;
                    if channel.request(hw, 0, [0x4b52, 0, 0])?[0] != 0x96a4 {
                        return Err(Error::Reply);
                    }
                    return Ok(channel);
                }
                (SYNC, ACK) | (_, SYNC) if own != ACK => {
                    // Only clear our producer and our consumer. The
                    // other two counters are owned by the remote CPU.
                    hw.barrier();
                    hw.write(TX, 0);
                    hw.write(RX + CONSUMER, 0);
                    hw.barrier();
                    hw.write(TX + STATE, if peer == SYNC { ACK } else { 0 });
                    channel.ring(hw);
                }
                (ACK, ACK | 0) => {
                    hw.write(TX + STATE, 0);
                    channel.ring(hw);
                }
                _ => (),
            }
            hw.delay_us(5);
        }
        Err(Error::Sync)
    }

    fn request(&mut self, hw: &mut impl Io, code: u32, data: [u32; 3]) -> Result<[u32; 2], Error> {
        self.exchange(hw, code, &data)
    }

    fn exchange<const N: usize>(
        &mut self,
        hw: &mut impl Io,
        code: u32,
        data: &[u32],
    ) -> Result<[u32; N], Error> {
        // The 128-byte IVC frame starts with an 8-byte header.
        if data.len() > 30 || N > 30 {
            return Err(Error::Reply);
        }
        let tx = hw.read(TX);
        let rx = hw.read(RX + CONSUMER);
        if !self.ready
            || hw.read(TX + STATE) != 0
            || hw.read(RX + STATE) != 0
            || hw.read(TX + CONSUMER) != tx
            || hw.read(RX) != rx
        {
            return Err(Error::Busy);
        }
        self.ready = false;
        hw.barrier();
        hw.write(TX + FRAME, code);
        hw.write(TX + FRAME + 4, 1); // ACK requested, poll for completion
        for i in 0..30 {
            hw.write(TX + FRAME + 8 + 4 * i, data.get(i).copied().unwrap_or(0));
        }
        hw.barrier();
        hw.write(TX, tx.wrapping_add(1));
        self.ring(hw);
        for _ in 0..20000 {
            let count = hw.read(RX);
            if count != rx {
                hw.barrier();
                if count != rx.wrapping_add(1) || hw.read(RX + STATE) != 0 {
                    return Err(Error::Reply);
                }
                let status = hw.read(RX + FRAME) as i32;
                let response = core::array::from_fn(|i| hw.read(RX + FRAME + 8 + 4 * i));
                hw.barrier();
                hw.write(RX + CONSUMER, count);
                self.ring(hw);
                self.ready = true;
                return if status == 0 {
                    Ok(response)
                } else {
                    Err(Error::Firmware(status))
                };
            }
            hw.delay_us(5);
        }
        Err(Error::Timeout)
    }

    pub fn clock_enabled(&mut self, hw: &mut impl Io, id: u16) -> Result<bool, Error> {
        let [val, _] = self.request(hw, 22, [(6 << 24) | u32::from(id), 0, 0])?;
        match val {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Reply),
        }
    }

    pub fn rate(&mut self, hw: &mut impl Io, id: u16) -> Result<u64, Error> {
        let [lo, hi] = self.request(hw, 22, [(1 << 24) | u32::from(id), 0, 0])?;
        Ok(u64::from(lo) | (u64::from(hi) << 32))
    }

    // Tegra194, controller 0. The UPHY request packs a zero 16-bit lane,
    // command 4 in the upper half, then the controller and enable bytes.
    pub fn c0_uphy(&mut self, hw: &mut impl Io) -> Result<(), Error> {
        self.request(hw, 69, [4 << 16, 1 << 8, 0]).map(|_| ())
    }

    #[cfg(any(test, feature = "xavier-ethernet"))]
    pub fn enable_rng1(&mut self, hw: &mut impl Io) -> Result<(), Error> {
        let enable = (7 << 24) | u32::from(super::storage_map::rng1::CLOCK);
        self.request(hw, 22, [enable, 0, 0]).map(|_| ())
    }

    #[cfg(any(test, feature = "xavier-ethernet"))]
    pub fn rng1_minimum_rate(&mut self, hw: &mut impl Io) -> Result<u64, Error> {
        // The R32 firmware on AGX Xavier reports a 115.2 MHz minimum.
        // Request it only when CCPLEX has no rate for this shared gate.
        let set = (2 << 24) | u32::from(super::storage_map::rng1::CLOCK);
        let [lo, hi] = self.request(hw, 22, [set, 0, 115_200_000])?;
        Ok(u64::from(lo) | (u64::from(hi) << 32))
    }

    #[cfg(any(test, feature = "xavier-ethernet"))]
    pub fn enable_eqos(&mut self, hw: &mut impl Io, clock: EthernetClock) -> Result<(), Error> {
        self.request(hw, 22, [(7 << 24) | clock as u32, 0, 0])
            .map(|_| ())
    }

    #[cfg(any(test, feature = "xavier-ethernet"))]
    pub fn eqos_rate(
        &mut self,
        hw: &mut impl Io,
        clock: EthernetClock,
        hz: u32,
    ) -> Result<u64, Error> {
        // SET_RATE takes a reserved word and a little-endian i64. These
        // clock rates fit in 32 bits and request() zeroes the high word.
        let [lo, hi] = self.request(hw, 22, [(2 << 24) | clock as u32, 0, hz])?;
        Ok(u64::from(lo) | (u64::from(hi) << 32))
    }

    pub fn c0_clock(&mut self, hw: &mut impl Io) -> Result<(), Error> {
        self.request(hw, 22, [(7 << 24) | u32::from(C0_CLOCK), 0, 0])
            .map(|_| ())
    }

    #[cfg(any(test, feature = "xavier-capture"))]
    pub fn enable_c5_clock(&mut self, hw: &mut impl Io) -> Result<(), Error> {
        self.request(hw, 22, [(7 << 24) | u32::from(C5_CLOCK), 0, 0])
            .map(|_| ())
    }

    #[cfg(any(test, feature = "xavier-capture"))]
    pub fn c5_clock_rate(&mut self, hw: &mut impl Io, hz: u32) -> Result<u64, Error> {
        let [lo, hi] = self.request(hw, 22, [(2 << 24) | u32::from(C5_CLOCK), 0, hz])?;
        Ok(u64::from(lo) | (u64::from(hi) << 32))
    }

    #[cfg(any(test, feature = "xavier-capture"))]
    pub fn enable_c5_power(&mut self, hw: &mut impl Io) -> Result<(), Error> {
        self.request(hw, 66, [1, u32::from(C5_POWER), 1])
            .map(|_| ())
    }

    #[cfg(any(test, feature = "xavier-gpu"))]
    pub fn gpu_power(&mut self, hw: &mut impl Io, on: bool) -> Result<(), Error> {
        self.request(hw, 66, [1, u32::from(GPU_POWER), u32::from(on)])
            .map(|_| ())
    }

    #[cfg(any(test, feature = "xavier-gpu"))]
    pub fn gpu_clock(&mut self, hw: &mut impl Io, id: u16, on: bool) -> Result<(), Error> {
        use super::storage_map::gpu::{FUSE_CLOCK, GPC_CLOCK, POWER_CLOCK};
        if !matches!(id, FUSE_CLOCK | GPC_CLOCK | POWER_CLOCK) {
            return Err(Error::Reply);
        }
        let op = if on { 7 } else { 8 };
        self.request(hw, 22, [(op << 24) | u32::from(id), 0, 0])
            .map(|_| ())
    }

    #[cfg(any(test, feature = "xavier-gpu"))]
    pub fn gpu_minimum(&mut self, hw: &mut impl Io, id: u16) -> Result<u64, Error> {
        // Low operating point observed on this kit with the R32 driver.
        use super::storage_map::gpu::{GPC_CLOCK, POWER_CLOCK};
        let hz = match id {
            GPC_CLOCK => 114_750_000,
            POWER_CLOCK => 204_000_000,
            _ => return Err(Error::Reply),
        };
        let [lo, hi] = self.request(hw, 22, [(2 << 24) | u32::from(id), 0, hz])?;
        Ok(u64::from(lo) | (u64::from(hi) << 32))
    }

    pub fn reset(&mut self, hw: &mut impl Io, line: Reset, asserted: bool) -> Result<(), Error> {
        self.request(hw, 20, [if asserted { 1 } else { 2 }, line as u32, 0])
            .map(|_| ())
    }

    pub fn power(&mut self, hw: &mut impl Io, domain: u16) -> Result<u32, Error> {
        self.request(hw, 66, [2, u32::from(domain), 0])
            .map(|r| r[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Firmware {
        words: BTreeMap<usize, u32>,
        stalled: bool,
        rtc_step: u8,
        rtc_wrong_size: bool,
        rtc_mode: Option<u32>,
    }

    impl Io for Firmware {
        fn read(&mut self, a: usize) -> u32 {
            match a {
                a if a == HSP + 0x380 => 0x8228,
                a if a == HSP + 0x90304 => 1 << 17,
                _ => self.words.get(&a).copied().unwrap_or(0),
            }
        }
        fn write(&mut self, a: usize, v: u32) {
            if a != HSP + 0x90300 {
                assert!(
                    a == TX
                        || a == TX + STATE
                        || a == RX + CONSUMER
                        || (TX + FRAME..TX + 256).contains(&a)
                );
                self.words.insert(a, v);
                return;
            }
            if self.stalled {
                return;
            }
            if self.read(TX + STATE) == SYNC {
                self.words.insert(RX + STATE, ACK);
            } else if self.read(RX + STATE) == ACK {
                self.words.insert(RX + STATE, 0);
            } else if self.read(TX) != self.read(TX + CONSUMER) {
                let next = self.read(TX);
                assert_eq!(self.read(TX + FRAME + 4), 1);
                let data = self.read(TX + FRAME + 8);
                let reply = match self.read(TX + FRAME) {
                    0 => data.wrapping_mul(2),
                    22 if data >> 24 == 6 => 1,
                    22 => 200000000,
                    66 => 2,
                    21 => {
                        // Check the actual IVC frame, including the packed
                        // repeated start, BPMP bus number and zero padding.
                        assert_eq!(data, 1);
                        assert_eq!(self.read(TX + FRAME + 12), 5);
                        let mut bytes = [0u8; 108];
                        for (i, word) in bytes.chunks_exact_mut(4).enumerate() {
                            word.copy_from_slice(&self.read(TX + FRAME + 20 + 4 * i).to_le_bytes());
                        }
                        let (segments, output): (&[u8], &[u8]) = match self.rtc_step {
                            0 => (&[104, 0, 0, 0, 1, 0, 3, 104, 0, 1, 0, 1, 0], &[2]),
                            1 => (&[104, 0, 0, 0, 2, 0, 4, 16], &[]),
                            2 => (
                                &[104, 0, 0, 0, 1, 0, 7, 104, 0, 1, 0, 7, 0],
                                &[58, 59, 23, 32, 1, 27, 1],
                            ),
                            _ => unreachable!(),
                        };
                        assert_eq!(self.read(TX + FRAME + 16) as usize, segments.len());
                        assert_eq!(&bytes[..segments.len()], segments);
                        assert!(bytes[segments.len()..].iter().all(|b| *b == 0));
                        let mut result = [0u8; 8];
                        result[..output.len()].copy_from_slice(output);
                        if self.rtc_step == 0
                            && let Some(mode) = self.rtc_mode
                        {
                            result[0] = mode as u8;
                        }
                        self.words.insert(
                            RX + FRAME + 12,
                            u32::from_le_bytes(result[..4].try_into().unwrap()),
                        );
                        self.words.insert(
                            RX + FRAME + 16,
                            u32::from_le_bytes(result[4..].try_into().unwrap()),
                        );
                        self.rtc_step += 1;
                        output.len() as u32 + u32::from(self.rtc_wrong_size)
                    }
                    20 | 69 => 0,
                    _ => unreachable!(),
                };
                self.words.insert(TX + CONSUMER, next);
                self.words.insert(RX + FRAME + 8, reply);
                self.words.insert(RX, next);
            }
        }
        fn barrier(&mut self) {}
        fn delay_us(&mut self, _: u32) {}
    }

    #[test]
    fn state_queries_and_counters() {
        let mut hw = Firmware::default();
        let mut channel = Channel::open(&mut hw).unwrap();
        assert_eq!(channel.power(&mut hw, 21), Ok(2));
        assert_eq!(channel.clock_enabled(&mut hw, 220), Ok(true));
        assert_eq!(channel.rate(&mut hw, 123), Ok(200000000));
        assert_eq!(hw.read(RX + CONSUMER), 4);
        for addr in [TX, TX + CONSUMER, RX, RX + CONSUMER] {
            hw.words.insert(addr, u32::MAX);
        }
        assert_eq!(channel.power(&mut hw, 21), Ok(2));
        assert_eq!(hw.read(RX + CONSUMER), 0);
        hw.stalled = true;
        assert_eq!(channel.power(&mut hw, 21), Err(Error::Timeout));
        assert_eq!(channel.power(&mut hw, 21), Err(Error::Busy));
    }

    #[test]
    fn calendar_latches_only_the_rtc_read_buffer_and_requires_a_complete_reply() {
        let mut hw = Firmware::default();
        let mut channel = Channel::open(&mut hw).unwrap();
        assert_eq!(channel.calendar(&mut hw), Ok([58, 59, 23, 32, 1, 27, 1]));
        assert_eq!(hw.rtc_step, 3);
        for mut hw in [
            Firmware {
                rtc_wrong_size: true,
                ..Default::default()
            },
            Firmware {
                rtc_mode: Some(3),
                ..Default::default()
            },
            Firmware {
                rtc_mode: Some(0),
                ..Default::default()
            },
        ] {
            let mut channel = Channel::open(&mut hw).unwrap();
            assert_eq!(channel.calendar(&mut hw), Err(Error::Reply));
            assert_eq!(hw.rtc_step, 1);
        }
    }

    #[test]
    fn eqos_clock_and_reset_layout() {
        let mut hw = Firmware::default();
        let mut channel = Channel::open(&mut hw).unwrap();
        channel.enable_rng1(&mut hw).unwrap();
        assert_eq!(hw.read(TX + FRAME + 8), 0x0700007c);
        assert_eq!(channel.rng1_minimum_rate(&mut hw), Ok(200_000_000));
        assert_eq!(hw.read(TX + FRAME + 8), 0x0200007c);
        assert_eq!(hw.read(TX + FRAME + 12), 0);
        assert_eq!(hw.read(TX + FRAME + 16), 115_200_000);
        assert_eq!(hw.read(TX + FRAME + 20), 0);
        channel.enable_eqos(&mut hw, EthernetClock::Axi).unwrap();
        assert_eq!(hw.read(TX + FRAME + 8), 0x07000020);
        channel
            .eqos_rate(&mut hw, EthernetClock::Tx, 125_000_000)
            .unwrap();
        assert_eq!(hw.read(TX + FRAME + 8), 0x02000023);
        assert_eq!(hw.read(TX + FRAME + 12), 0);
        assert_eq!(hw.read(TX + FRAME + 16), 125_000_000);
        assert_eq!(hw.read(TX + FRAME + 20), 0);
        channel.reset(&mut hw, Reset::Eqos, true).unwrap();
        assert_eq!(hw.read(TX + FRAME + 8), 1);
        assert_eq!(hw.read(TX + FRAME + 12), 17);
    }

    #[test]
    fn controller_zero_only() {
        let mut hw = Firmware::default();
        let mut ch = Channel::open(&mut hw).unwrap();
        ch.c0_uphy(&mut hw).unwrap();
        assert_eq!(hw.read(TX + FRAME), 69);
        assert_eq!(hw.read(TX + FRAME + 8), 0x40000);
        assert_eq!(hw.read(TX + FRAME + 12), 256);
        ch.c0_clock(&mut hw).unwrap();
        assert_eq!(hw.read(TX + FRAME + 8), 0x070000dc);
        ch.reset(&mut hw, Reset::Apb, false).unwrap();
        assert_eq!(hw.read(TX + FRAME + 8), 2);
        assert_eq!(hw.read(TX + FRAME + 12), 121);
        ch.reset(&mut hw, Reset::Core, true).unwrap();
        assert_eq!(hw.read(TX + FRAME + 8), 1);
        assert_eq!(hw.read(TX + FRAME + 12), 116);
        assert_eq!(ch.power(&mut hw, C0_POWER), Ok(2));
    }

    #[test]
    fn missing_doorbell_and_stalled_peer() {
        assert_eq!(doorbell(0), None);
        assert_eq!(doorbell(0xffff), None);
        assert_eq!(doorbell(0x8228), Some(HSP + 0x90300));
        let mut hw = Firmware {
            stalled: true,
            ..Default::default()
        };
        assert!(matches!(Channel::open(&mut hw), Err(Error::Sync)));
    }
}
