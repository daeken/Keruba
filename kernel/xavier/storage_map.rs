//! Admit only the CBoot resource layout used by the AGX Xavier kit.
//! Byte comparisons keep malformed, disabled and repeated nodes out.
use super::board::{self, Board, Visitor};
#[cfg(any(test, feature = "xavier-capture"))]
#[path = "c5_map.rs"]
pub mod c5;
#[cfg(any(test, feature = "xavier-ethernet"))]
#[path = "ethernet_map.rs"]
pub mod ethernet;
#[cfg(any(test, feature = "xavier-gpu"))]
#[path = "gpu_map.rs"]
pub mod gpu;
#[cfg(any(test, feature = "xavier-ethernet"))]
#[path = "rng1_map.rs"]
pub mod rng1;

pub const MMC: usize = 0x0346_0000;
pub const APPL: usize = 0x1418_0000;
pub const DBI: usize = 0x3800_0000;
pub const ATU: usize = 0x3804_0000;

pub const P2U: usize = 0x03e3_0000;
pub const MEM: usize = 0x1b_4000_0000;
pub const BUS_MEM: usize = 0x4000_0000;

#[derive(Default)]
struct Map {
    item: u8,
    seen: u8,
    fields: u16,
    phys: u8,
    phy: Option<u8>,
    lane_fields: u8,
    hsio: bool,
    saw_hsio: bool,
}

pub(super) fn spans(value: &[u8], ranges: &[(usize, usize)]) -> bool {
    value.len() == 16 * ranges.len()
        && value
            .chunks_exact(16)
            .zip(ranges)
            .all(|(cell, &(base, len))| {
                board::word(cell, 0) == Some(0)
                    && board::word(cell, 4) == Some(base)
                    && board::word(cell, 8) == Some(0)
                    && board::word(cell, 12) == Some(len)
            })
}

fn cells(v: &[u8], expected: &[usize]) -> bool {
    v.len() == expected.len() * 4
        && expected
            .iter()
            .enumerate()
            .all(|(i, n)| board::word(v, 4 * i) == Some(*n))
}

impl Visitor<'_> for Map {
    fn begin(&mut self, depth: usize, name: &[u8]) -> Option<()> {
        if depth == 2 {
            self.hsio = name == b"hsio_p2u";
            if self.hsio && self.saw_hsio {
                return None;
            }
            self.saw_hsio |= self.hsio;
            self.fields = 0;
            self.item = match name {
                b"tegra-hsp@3c00000" => 1,
                b"bpmp" => 2,
                b"sdhci@3460000" => 4,
                b"pcie@14180000" => 8,
                _ => 0,
            };
            if self.seen & self.item != 0 {
                return None;
            }
        } else if depth == 3 && self.hsio {
            self.phy = match name {
                b"p2u@03e30000" => Some(0),
                b"p2u@03e40000" => Some(1),
                b"p2u@03e50000" => Some(2),
                b"p2u@03e60000" => Some(3),
                _ => None,
            };
            self.lane_fields = 0;
        }
        Some(())
    }

    fn property(&mut self, depth: usize, key: &[u8], v: &[u8]) -> Option<()> {
        if self.hsio && depth == 2 {
            let bit = match key {
                b"compatible" => board::includes(v, b"simple-bus").then_some(1)?,
                b"ranges" => v.is_empty().then_some(2)?,
                b"status" => matches!(v, b"okay\0" | b"ok\0").then_some(4)?,
                _ => return Some(()),
            };
            if self.fields & bit != 0 {
                return None;
            }
            self.fields |= bit;
        }
        if depth == 3 && self.hsio {
            let Some(lane) = self.phy else {
                return Some(());
            };
            let index = usize::from(lane);
            let bit = match key {
                b"compatible" => board::includes(v, b"nvidia,phy-p2u").then_some(1)?,
                b"reg" => spans(v, &[(P2U + (index << 16), 0x10000)]).then_some(2)?,
                b"phandle" => cells(v, &[0x14 + index]).then_some(4)?,
                b"status" => matches!(v, b"okay\0" | b"ok\0").then_some(8)?,
                _ => return Some(()),
            };
            if self.lane_fields & bit != 0 {
                return None;
            }
            self.lane_fields |= bit;
        }
        if depth != 2 || self.item == 0 {
            return Some(());
        }
        let b = match key {
            b"compatible" => {
                let ok = match self.item {
                    1 => board::includes(v, b"nvidia,tegra186-hsp"),
                    2 => board::includes(v, b"nvidia,tegra186-bpmp"),
                    4 => board::includes(v, b"nvidia,tegra194-sdhci"),
                    _ => board::includes(v, b"nvidia,tegra194-pcie"),
                };
                ok.then_some(1)?
            }
            b"reg" => {
                let ok = match self.item {
                    1 => spans(v, &[(0x03c0_0000, 0xa0000)]),
                    2 => spans(
                        v,
                        &[
                            (0x0d00_0000, 0x800000),
                            (0x4004_e000, 0x1000),
                            (0x4004_f000, 0x1000),
                        ],
                    ),
                    4 => spans(v, &[(MMC, 0x20000)]),
                    _ => spans(v, &[(APPL, 0x20000), (DBI, 0x40000), (ATU, 0x40000)]),
                };
                ok.then_some(2)?
            }
            b"status" => matches!(v, b"okay\0" | b"ok\0").then_some(4)?,
            b"clocks" if self.item == 4 => {
                cells(v, &[4, 123, 4, 102, 4, 237, 4, 219]).then_some(8)?
            }
            b"non-removable" if self.item == 4 => v.is_empty().then_some(16)?,
            b"phys" if self.item == 8 => cells(v, &[0x14, 0x15, 0x16, 0x17]).then_some(8)?,
            b"clocks" if self.item == 8 => cells(v, &[4, 220, 4, 319]).then_some(16)?,
            b"resets" if self.item == 8 => cells(v, &[5, 121, 5, 116]).then_some(32)?,
            b"power-domains" if self.item == 8 => cells(v, &[3, 21]).then_some(64)?,
            b"nvidia,controller-id" if self.item == 8 => cells(v, &[3, 0]).then_some(128)?,
            b"dma-coherent" if self.item == 8 => v.is_empty().then_some(256)?,
            b"nvidia,disable-clock-request" if self.item == 8 => v.is_empty().then_some(512)?,
            b"ranges" if self.item == 8 => (v.len().is_multiple_of(28)
                && v.chunks_exact(28).any(|e| {
                    cells(
                        e,
                        &[
                            0x82000000,
                            0,
                            BUS_MEM,
                            MEM >> 32,
                            MEM & 0xffff_ffff,
                            0,
                            0xc0000000,
                        ],
                    )
                }))
            .then_some(1024)?,
            _ => return Some(()),
        };
        if self.fields & b != 0 {
            return None;
        }
        self.fields |= b;
        Some(())
    }

    fn end(&mut self, depth: usize) -> Option<()> {
        if depth == 3 && self.hsio {
            if let Some(lane) = self.phy.take() {
                if self.lane_fields & 7 != 7 || self.phys & (1 << lane) != 0 {
                    return None;
                }
                self.phys |= 1 << lane;
            }
        }
        if depth == 2 && self.hsio && self.fields & 3 != 3 {
            return None;
        }
        if depth == 2 && self.item != 0 {
            let required = match self.item {
                4 => 31,
                8 => 2047,
                _ => 3,
            };
            if self.fields & required != required {
                return None;
            }
            self.seen |= self.item;
        }
        Some(())
    }
}

pub fn available(dtb: &[u8]) -> bool {
    let mut map = Map::default();
    board::inspect(dtb, &mut map) == Some(Board::Xavier) && map.seen == 15 && map.phys == 15
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicting_or_disabled_controller_is_not_admitted() {
        let mut m = Map::default();
        m.begin(2, b"pcie@14180000").unwrap();
        assert_eq!(m.property(2, b"status", b"disabled\0"), None);
        assert_eq!(m.property(2, b"reg", &[0; 48]), None);
        assert_eq!(
            m.property(2, b"compatible", b"nvidia,tegra194-pcie-ep\0"),
            None
        );
        m.property(2, b"status", b"okay\0").unwrap();
        assert_eq!(m.property(2, b"status", b"okay\0"), None);
        assert_eq!(m.end(2), None);
    }
}
