//! R32 AGX Xavier kit. The EQOS reset and the Marvell PHY's active-low
//! reset on PG.05 are independent. Only the MAC uses BPMP reset 17.
use super::super::{
    bpmp::{Channel, EthernetClock as Clock, Io, Reset},
    storage_map::ethernet::{GPIO, PADS},
};
use super::{EQOS, Error, Poll, change, wait};

const PHY_RESET: usize = GPIO + 5 * 0x20;
const MDIO: usize = EQOS + 0x200;
const MDIO_DATA: usize = MDIO + 4;
const BUSY: u32 = 1;
const PAGE: u32 = 22;
const ID: u32 = 0x0141_0dd0; // 88E151x family, excluding revision
const PAD: usize = EQOS + 0x8800;
const CAL: usize = PAD + 4;
const STATUS: usize = PAD + 12;
const ACTIVE: u32 = 1 << 31;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Link {
    pub speed: u32,
    pub revision: u8,
}

fn pads(hw: &mut impl Io) -> Result<(), Error> {
    // The boot configuration supplies voltage and drive strength. Only
    // change tristate and the input buffer of the actual Ethernet pins.
    for offset in (0..=0x70).step_by(8) {
        if offset == 0x50 {
            continue;
        } // compensation, not an I/O pin
        let reg = PADS + offset;
        let input = matches!(offset, 0x20 | 0x28 | 0x30 | 0x38 | 0x40 | 0x60 | 0x70);
        if hw.read(reg) & 3 != 0 {
            return Err(Error::Pin(offset));
        }
        let enable = if input { 1 << 6 } else { 0 };
        change(hw, reg, (1 << 4) | (1 << 6), enable);
        if hw.read(reg) & 0x53 != enable {
            return Err(Error::Pin(offset));
        }
    }
    Ok(())
}

fn reset_phy(hw: &mut impl Io) -> Result<(), Error> {
    let value = PHY_RESET + 0x10;
    change(hw, value, 1, 0);
    change(hw, PHY_RESET + 0xc, 1, 0); // driven output
    change(hw, PHY_RESET, 0, 3); // GPIO, direction out
    hw.barrier();
    hw.delay_us(10_000);
    change(hw, value, 0, 1);
    hw.barrier();
    if hw.read(value) & 1 == 0 || hw.read(PHY_RESET) & 3 != 3 {
        return Err(Error::Gpio);
    }
    hw.delay_us(15_000);
    Ok(())
}

fn calibrate(hw: &mut impl Io) -> Result<(), Error> {
    change(hw, PAD, 0, ACTIVE);
    hw.delay_us(2);
    change(hw, CAL, 0, ACTIVE | (1 << 29));
    let started = wait(hw, STATUS, ACTIVE, ACTIVE, 100, Poll::CalibrationStart);
    let result = started.and_then(|_| wait(hw, STATUS, ACTIVE, 0, 1000, Poll::CalibrationEnd));
    change(hw, PAD, ACTIVE, 0);
    result
}

// Clause 22, strapped PHY address zero. A divider of 102 keeps MDC
// below 2.5 MHz even at the upper bound of the controller clock.
fn mdio(hw: &mut impl Io, register: u32, value: Option<u16>) -> Result<u16, Error> {
    wait(hw, MDIO, BUSY, 0, 5000, Poll::Mdio)?;
    let command = if let Some(data) = value {
        hw.write(MDIO_DATA, u32::from(data));
        1
    } else {
        3
    };
    hw.write(MDIO, (register << 16) | (4 << 8) | (command << 2) | BUSY);
    wait(hw, MDIO, BUSY, 0, 5000, Poll::Mdio)?;
    Ok(hw.read(MDIO_DATA) as u16)
}

fn resolve(status: u16) -> Option<u32> {
    if status & 0x2c00 != 0x2c00 {
        return None;
    } // full duplex, resolved, link
    match status >> 14 {
        2 => Some(1000),
        1 => Some(100),
        0 => Some(10),
        _ => None,
    }
}

fn negotiate(hw: &mut impl Io) -> Result<Link, Error> {
    let id = u32::from(mdio(hw, 2, None)?) << 16 | u32::from(mdio(hw, 3, None)?);
    if id & !15 != ID {
        return Err(Error::Phy(id));
    }
    // RGMII-ID on this board requires both delays in the PHY.
    mdio(hw, PAGE, Some(2))?;
    let control = mdio(hw, 21, None)?;
    mdio(hw, 21, Some(control | 0x30))?;
    mdio(hw, PAGE, Some(0))?;
    mdio(hw, 0, Some(0x9000))?; // software reset, autonegotiation enabled
    let mut reset = true;
    for _ in 0..500 {
        hw.delay_us(1000);
        if mdio(hw, 0, None)? & 0x8000 == 0 {
            reset = false;
            break;
        }
    }
    if reset {
        return Err(Error::PhyReset);
    }
    mdio(hw, PAGE, Some(2))?;
    let control = mdio(hw, 21, None)?;
    mdio(hw, PAGE, Some(0))?;
    if control & 0x30 != 0x30 {
        return Err(Error::Delay(control));
    }
    mdio(hw, 0, Some(0x1200))?; // start a fresh exchange with the switch
    let mut status = 0;
    for _ in 0..800 {
        hw.delay_us(10_000);
        status = mdio(hw, 17, None)?;
        if let Some(speed) = resolve(status) {
            return Ok(Link {
                speed,
                revision: (id & 15) as u8,
            });
        }
    }
    Err(Error::NoLink(status))
}

fn rate(hw: &mut impl Io, fw: &mut Channel, which: Clock, hz: u32) -> Result<(), Error> {
    if fw.rate(hw, which as u16)? != u64::from(hz) {
        let actual = fw.eqos_rate(hw, which, hz)?;
        if actual != u64::from(hz) {
            return Err(Error::Rate(which as u16, actual));
        }
    }
    Ok(())
}

pub(super) fn start(hw: &mut impl Io, fw: &mut Channel) -> Result<Link, Error> {
    for clock in [Clock::Axi, Clock::Rx, Clock::Ptp, Clock::Tx] {
        fw.enable_eqos(hw, clock)?;
    }
    rate(hw, fw, Clock::Axi, 125_000_000)?;
    rate(hw, fw, Clock::Tx, 125_000_000)?;
    pads(hw)?;
    reset_phy(hw)?;
    fw.reset(hw, Reset::Eqos, true)?;
    hw.delay_us(3000);
    fw.reset(hw, Reset::Eqos, false)?;
    hw.delay_us(3000);
    let rev = hw.read(EQOS + 0x110);
    // The kit reports 0x1050. GMAC 5.00 retains the 4.10 normal
    // descriptors and queue registers used by this driver.
    if !matches!(rev as u8, 0x41 | 0x50) {
        return Err(Error::Version(rev));
    }
    hw.write(EQOS + 0x1000, 1);
    wait(hw, EQOS + 0x1000, 1, 0, 100_000, Poll::DmaReset)?;
    hw.write(EQOS + 0xdc, 124); // 125 MHz AXI slave, one microsecond
    let link = negotiate(hw)?;
    if link.speed > 10 {
        calibrate(hw)?;
    }
    rate(
        hw,
        fw,
        Clock::Tx,
        link.speed * if link.speed == 1000 { 125_000 } else { 250_000 },
    )?;
    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_live_resolved_full_duplex() {
        assert_eq!(resolve(0xac00), Some(1000));
        assert_eq!(resolve(0x6c00), Some(100));
        assert_eq!(resolve(0x2c00), Some(10));
        for status in [0, 0x8000, 0x8c00, 0xa400, 0xa800, 0xffff] {
            assert_eq!(resolve(status), None);
        }
    }
}
