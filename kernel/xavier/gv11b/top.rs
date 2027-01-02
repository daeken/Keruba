//! Chained device records in the GV11B TOP register file.
//! Field definitions and hardware limits come from NVIDIA's R32 hw_top_gv11b.h
//! and hw_proj_gv11b.h. Engine numbers and runlists come from the chip itself.
use super::{BASE, Event, Io};

pub const ENABLE: usize = BASE + 0x200;
pub const PFIFO: u32 = 1 << 8;
const RECORDS: usize = BASE + 0x22700;
const MORE: u32 = 1 << 31;
const GRAPHICS: u32 = 0;
const LOGICAL_COPY: u32 = 0x13;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Engine {
    pub kind: u32,
    pub instance: u8,
    pub id: u8,
    pub runlist: u8,
    pub intr: u8,
    pub reset: u8,
    pub base: u32,
    pub fault: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub graphics: Engine,
    pub copy: Engine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Chain,
    Duplicate,
    Encoding,
    Graphics,
    NoAsyncCopy,
}

fn decode(words: &[u32], mut emit: impl FnMut(Engine)) -> Result<Route, Invalid> {
    // One ENUM, one TYPE, and one DATA packet per engine, in any order.
    // TOP also lists non-schedulable devices. Never infer a missing ID as 0.
    let mut packets = [None; 4];
    let mut graphics = None;
    let mut copy = [None; 16];
    let mut ids: u16 = 0;
    for &word in words {
        let tag = (word & 3) as usize;
        if tag == 0 {
            if word != 0 || packets != [None; 4] {
                return Err(Invalid::Chain);
            }
            continue;
        }
        if packets[tag].replace(word).is_some() {
            return Err(Invalid::Duplicate);
        }
        if word & MORE != 0 {
            continue;
        }
        let [_, data, routing, kind] = core::mem::take(&mut packets);
        let kind = (kind.ok_or(Invalid::Encoding)? & !MORE) >> 2;
        if !matches!(kind, GRAPHICS | LOGICAL_COPY) {
            continue;
        }
        let data = data.ok_or(Invalid::Encoding)?;
        let routing = routing.ok_or(Invalid::Encoding)?;
        if data & (1 << 30) != 0 || routing & 0x3c != 0x3c {
            return Err(Invalid::Encoding);
        }
        let e = Engine {
            kind,
            instance: ((data >> 26) & 15) as u8,
            id: ((routing >> 26) & 15) as u8,
            runlist: ((routing >> 21) & 15) as u8,
            intr: ((routing >> 15) & 31) as u8,
            reset: ((routing >> 9) & 31) as u8,
            base: data & 0xfff000,
            fault: (data & 4 != 0).then_some(((data >> 3) & 127) as u8),
        };
        emit(e);
        let slot = match kind {
            GRAPHICS => &mut graphics,
            _ => &mut copy[e.instance as usize],
        };
        if ids & (1 << e.id) != 0 || slot.replace(e).is_some() {
            return Err(Invalid::Duplicate);
        }
        ids |= 1 << e.id;
    }
    if packets != [None; 4] {
        return Err(Invalid::Chain);
    }
    let graphics = graphics.ok_or(Invalid::Graphics)?;
    let copy = copy
        .into_iter()
        .flatten()
        .find(|e| e.runlist != graphics.runlist)
        .ok_or(Invalid::NoAsyncCopy)?;
    Ok(Route { graphics, copy })
}

/// The two logical copy engines sharing the GR runlist must come out
/// of reset before RAMFC advertises GR+CE. Verify the fixed silicon route
/// before using the corresponding constant MC bits. Do not construct a
/// reset mask from untrusted TOP data.
#[cfg(any(test, keruba_gv11b_gr))]
fn matches_gr_group(words: &[u32]) -> bool {
    let mut seen = 0u8;
    let group = decode(words, |e| {
        seen |= match (e.kind, e.instance, e.id, e.runlist, e.reset, e.base) {
            (GRAPHICS, 0, 0, 0, 12, 0x400000) => 1,
            (LOGICAL_COPY, 0, 2, 0, 6, 0x104000) => 2,
            (LOGICAL_COPY, 1, 3, 0, 7, 0x104000) => 4,
            (LOGICAL_COPY, 2, 1, 1, 21, 0x104000) => 8,
            _ => 16,
        };
    });
    group.is_ok() && seen == 15
}

#[cfg(any(test, keruba_gv11b_gr))]
pub fn graphics_group(hw: &mut impl Io) -> bool {
    let words: [u32; 64] = core::array::from_fn(|i| hw.read(RECORDS + 4 * i));
    matches_gr_group(&words) && pbdma(hw) == [1, 1, 2] && hw.read(BASE + 0x204) & 7 == 7
}

pub fn pbdma(hw: &mut impl Io) -> [u32; 3] {
    core::array::from_fn(|i| hw.read(BASE + 0x2390 + i * 4))
}

pub fn read(hw: &mut impl Io, report: &mut impl FnMut(Event)) -> Result<Route, Invalid> {
    let enable = hw.read(ENABLE);
    let counts = [0x22430, 0x22434, 0x22438, 0x22444].map(|offset| hw.read(BASE + offset) & 31);
    report(Event::Top(enable, counts));
    if enable & PFIFO != 0 {
        report(Event::Pbdma(pbdma(hw)));
    }
    let words: [u32; 64] = core::array::from_fn(|i| hw.read(RECORDS + 4 * i));
    for (i, &word) in words.iter().enumerate() {
        if word != 0 {
            report(Event::Record(i, word));
        }
    }
    decode(&words, |engine| report(Event::Engine(engine)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GR: [u32; 3] = [MORE | 0x183e, MORE | 0x400005, 3];
    const CE: [u32; 3] = [MORE | 0x4f, MORE | 0x0842aa3e, 0x0410401d];

    #[test]
    fn xavier_first_live_top_table() {
        // KerubaHD83, first-gpu.bin, SHA256 6a33fedcfc8a0f9462da06d9d4c005905fba77aa9c58a21f9f72b90fae3dac9d.
        let mut words = [0; 64];
        words[..12].copy_from_slice(&[
            0x8006183e, 0x80000003, 0x00400205, 0x88028c3e, 0x8000004f, 0x0010407d, 0x8c030e3e,
            0x8000004f, 0x04104085, 0x8423aa3e, 0x8000004f, 0x0810408d,
        ]);
        assert!(matches_gr_group(&words));
        for pos in [0, 3, 6, 9] {
            let mut altered = words;
            altered[pos] ^= 0x200;
            assert!(!matches_gr_group(&altered));
        }
        assert!(!matches_gr_group(&words[3..]));
        let mut engines = 0;
        let route = decode(&words, |_| engines += 1).unwrap();
        assert_eq!(engines, 4);
        assert_eq!(route.graphics.id, 0);
        assert_eq!(route.graphics.runlist, 0);
        assert_eq!(
            route.copy,
            Engine {
                kind: LOGICAL_COPY,
                instance: 2,
                id: 1,
                runlist: 1,
                intr: 7,
                reset: 21,
                base: 0x104000,
                fault: Some(17)
            }
        );
    }

    #[test]
    fn uses_engine_routing_even_when_gr_is_last() {
        let route = decode(&[CE, GR].concat(), |_| {}).unwrap();
        assert_eq!(route.graphics.reset, 12);
        assert_eq!(route.graphics.runlist, 0);
        assert_eq!(
            route.copy,
            Engine {
                kind: LOGICAL_COPY,
                instance: 1,
                id: 2,
                runlist: 2,
                intr: 5,
                reset: 21,
                base: 0x104000,
                fault: Some(3)
            }
        );
        let mut shared = CE;
        shared[1] &= !(15 << 21);
        assert_eq!(
            decode(&[GR, shared].concat(), |_| {}),
            Err(Invalid::NoAsyncCopy)
        );
    }

    #[test]
    fn rejects_incomplete_or_ambiguous_records() {
        assert_eq!(decode(&GR[..2], |_| {}), Err(Invalid::Chain));
        assert_eq!(decode(&[MORE | 3, 0], |_| {}), Err(Invalid::Chain));
        assert_eq!(decode(&[GR, GR].concat(), |_| {}), Err(Invalid::Duplicate));
        assert_eq!(decode(&[CE, CE].concat(), |_| {}), Err(Invalid::Duplicate));
        assert_eq!(decode(&[3], |_| {}), Err(Invalid::Encoding));
        let mut unassigned = CE;
        unassigned[1] &= !0x10;
        assert_eq!(
            decode(&[GR, unassigned].concat(), |_| {}),
            Err(Invalid::Encoding)
        );
    }
}
